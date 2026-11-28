//! Firmware of the dimmer on the Olimex ESP32-H2-DevKit-LiPo.
//!
//! The firmware is a Matter device on Thread. It has these endpoints:
//!
//! - Endpoint 1: an On/Off light, which is the test device of rs-matter. The
//!   light is a placeholder, so that Home Assistant has a device to control.
//! - Endpoint 2: a Generic Switch for the centre button. It sends the Switch
//!   events `InitialPress`, `LongPress`, `ShortRelease` and `LongRelease`.
//!
//! The firmware keeps its Matter state and its Thread state in the NVS
//! partition of the flash. After a reset, the device joins Thread again
//! without a new commission. To erase the state, hold BUT1 (GPIO9) for
//! [`RESET_SECS`] seconds. The device then restarts and opens a new
//! commissioning window.
//!
//! The firmware also writes one log line for each press and release of the
//! five buttons and for each detent of the wheel. Only the centre button
//! sends Matter events.
//!
//! Wiring (all on header J1; COMA and COMB go to GND):
//!
//! | ANO pin | Function | GPIO | J1 pin |
//! |---------|----------|------|--------|
//! | ENCA    | wheel A  | 4    | 9      |
//! | ENCB    | wheel B  | 5    | 10     |
//! | SW1     | centre   | 0    | 3      |
//! | SW2     | down     | 1    | 4      |
//! | SW3     | right    | 3    | 6      |
//! | SW4     | up       | 13   | 7      |
//! | SW5     | left     | 14   | 8      |
//!
//! The breakout has no pull-up resistors, so each input uses the internal
//! pull-up. A closed contact reads low.

#![no_std]
#![no_main]
#![recursion_limit = "256"]
// The executor runs on one core, so its futures need not be `Send`.
#![allow(clippy::future_not_send)]

use core::future::Future;
use core::pin::pin;

use embassy_embedded_hal::adapter::BlockingAsync;
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer};
use esp_alloc::heap_allocator;
use esp_backtrace as _;
use esp_bootloader_esp_idf::partitions::{
    DataPartitionSubType, PARTITION_TABLE_MAX_LEN, PartitionType, read_partition_table,
};
use esp_hal::Blocking;
use esp_hal::flash::{Config as FlashConfig, Flash};
use esp_hal::gpio::{AnyPin, Input, InputConfig, Level, Pull};
use esp_hal::ram;
use esp_hal::timer::timg::TimerGroup;
use esp_metadata_generated::memory_range;
use log::{info, warn};
use logic::button::{Button, SwitchEvent};
use logic::quadrature::{Decoder, Step};
use rs_matter_embassy::matter::crypto::{Crypto, default_crypto};
use rs_matter_embassy::matter::dm::clusters::app::on_off::test::TestOnOffDeviceLogic;
use rs_matter_embassy::matter::dm::clusters::app::on_off::{self, OnOffHooks};
use rs_matter_embassy::matter::dm::clusters::basic_info::BasicInfoConfig;
use rs_matter_embassy::matter::dm::clusters::decl::switch::{
    self, ClusterHandler as _, Feature as SwitchFeature,
};
use rs_matter_embassy::matter::dm::clusters::desc::{self, ClusterHandler as _};
use rs_matter_embassy::matter::dm::devices::test::{
    DAC_PRIVKEY, TEST_BASIC_COMM, TEST_DEV_ATT, TEST_DEV_DET,
};
use rs_matter_embassy::matter::dm::devices::{DEV_TYPE_GENERIC_SWITCH, DEV_TYPE_ON_OFF_LIGHT};
use rs_matter_embassy::matter::dm::endpoints::ROOT_ENDPOINT_ID;
use rs_matter_embassy::matter::dm::{
    Async, Cluster, Dataver, EmptyHandler, Endpoint, Handler, HandlerContext, MatchContext, Node,
    NonBlockingHandler, ReadContext, ReadReply,
};
use rs_matter_embassy::matter::error::{Error, ErrorCode};
use rs_matter_embassy::matter::persist::{KvBlobStore, VENDOR_KEYS_START};
use rs_matter_embassy::matter::utils::init::InitMaybeUninit;
use rs_matter_embassy::matter::utils::sync::MaybeSend;
use rs_matter_embassy::matter::{BasicCommData, clusters, devices, root_endpoint, with};
use rs_matter_embassy::persist::SeqMapKvBlobStore;
use rs_matter_embassy::rand::reseeding_csprng;
use rs_matter_embassy::stack::MatterStack;
use rs_matter_embassy::stack::wireless::BTP_BUMP_SIZE;
use rs_matter_embassy::wireless::esp::EspThreadRadio;
use rs_matter_embassy::wireless::{EmbassyThread, EmbassyThreadNetwork};
use tinyrlibc as _;

extern crate alloc;

macro_rules! mk_static {
    ($t:ty) => {{
        static STATIC_CELL: static_cell::StaticCell<$t> = static_cell::StaticCell::new();
        STATIC_CELL.uninit()
    }};
}

/// The memory for the futures that the `run*` methods of the stack make.
/// The value comes from the `light_thread_coex` example of rs-matter-embassy.
const BUMP_SIZE: usize = 22000 + BTP_BUMP_SIZE;

/// The heap for Thread, BLE and the `x509` dependency of Matter.
const HEAP_SIZE: usize = 100 * 1024;

const RECLAIMED_RAM: usize =
    memory_range!("DRAM2_UNINIT").end - memory_range!("DRAM2_UNINIT").start;

/// How long BUT1 (GPIO9) must stay pressed to erase the Matter state.
const RESET_SECS: u64 = 3;

/// The time added to each Matter retransmission, in milliseconds.
///
/// A packet of 1.2 KB takes about 0.6 s to cross the Thread mesh in each
/// direction. The default first retry comes after about 330 ms, so the
/// retries fill the mesh and the packets do not arrive. The value goes in
/// through the ICD fast-poll setting of the transport, which adds it to each
/// retry. If the device becomes an ICD, the ICD cluster sets this value too.
const RETRY_BOOST_MS: u32 = 1500;

/// The time that a contact must stay stable after an edge.
const DEBOUNCE: Duration = Duration::from_millis(10);

/// The number of valid quadrature transitions between two detents of the wheel.
const QUARTERS_PER_DETENT: i8 = 2;

/// The wiring makes the decoder count clockwise turns as anticlockwise.
const REVERSE: bool = true;

/// The light endpoint. Endpoint 0 is the root endpoint.
const LIGHT_ENDPOINT_ID: u16 = 1;

/// The Generic Switch endpoint of the centre button.
const CENTRE_ENDPOINT_ID: u16 = 2;

/// A press of this length or more is a long press, in milliseconds.
const LONG_PRESS_MS: u64 = 500;

/// A debounced change of a button contact.
#[derive(Debug, Clone, Copy)]
struct Edge {
    pressed: bool,
    at_ms: u64,
}

/// The queue of contact changes from a button task to its switch handler.
type EdgeQueue = Channel<CriticalSectionRawMutex, Edge, 8>;

/// The contact changes of the centre button.
static CENTRE_EDGES: EdgeQueue = Channel::new();

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    esp_println::logger::init_logger_from_env();
    info!("dimmer: starting");

    heap_allocator!(size: HEAP_SIZE - RECLAIMED_RAM);
    heap_allocator!(#[ram(reclaimed)] size: RECLAIMED_RAM);

    let peripherals = esp_hal::init(esp_hal::Config::default());

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

    spawn_inputs(
        spawner,
        [
            ("centre", peripherals.GPIO0.into()),
            ("down", peripherals.GPIO1.into()),
            ("right", peripherals.GPIO3.into()),
            ("up", peripherals.GPIO13.into()),
            ("left", peripherals.GPIO14.into()),
        ],
        peripherals.GPIO4.into(),
        peripherals.GPIO5.into(),
    );

    // The TRNG and ADC1 seed a CSPRNG that reseeds itself.
    let _trng_source = esp_hal::rng::TrngSource::new(peripherals.RNG, peripherals.ADC1);
    let crypto = default_crypto(
        reseeding_csprng(esp_hal::rng::Trng::try_new().unwrap(), 1000).unwrap(),
        DAC_PRIVKEY,
    );
    let mut weak_rand = crypto.weak_rand().unwrap();

    // The EUI-64 and the discriminator come from the eFuse MAC address, so
    // that they stay the same after a reset.
    let ieee_eui64 = EspThreadRadio::ieee_eui64();
    let discriminator = u16::from_be_bytes([ieee_eui64[6], ieee_eui64[7]]) & 0x0fff;

    let stack =
        mk_static!(MatterStack<BUMP_SIZE, EmbassyThreadNetwork>).init_with(MatterStack::init(
            &BASIC_INFO,
            BasicCommData {
                password: TEST_BASIC_COMM.password,
                discriminator,
            }
            .into(),
            &TEST_DEV_ATT,
        ));

    let on_off = on_off::OnOffHandler::new_standalone(
        Dataver::new_rand(&mut weak_rand),
        LIGHT_ENDPOINT_ID,
        VENDOR_KEYS_START + 0x10,
        TestOnOffDeviceLogic::new(false),
    );

    let handler = EmptyHandler
        // The root endpoint clusters that the application supplies. The stack
        // adds the network clusters, because only the stack knows the state
        // of the network driver.
        .chain(
            |e, _| e == ROOT_ENDPOINT_ID,
            Async(MatterStack::<0, EmbassyThreadNetwork>::root_handler(
                stack.matter(),
                &(),
                &mut weak_rand,
            )),
        )
        .chain(
            |e, c| e == LIGHT_ENDPOINT_ID && c == TestOnOffDeviceLogic::CLUSTER.id,
            Async(on_off::HandlerAdaptor(&on_off)),
        )
        .chain(
            |e, c| e == LIGHT_ENDPOINT_ID && c == desc::DescHandler::CLUSTER.id,
            Async(desc::DescHandler::new(Dataver::new_rand(&mut weak_rand)).adapt()),
        )
        .chain(
            |e, c| e == CENTRE_ENDPOINT_ID && c == desc::DescHandler::CLUSTER.id,
            Async(desc::DescHandler::new(Dataver::new_rand(&mut weak_rand)).adapt()),
        )
        .chain(
            |e, c| e == CENTRE_ENDPOINT_ID && c == SwitchHandler::CLUSTER.id,
            Async(SwitchHandler::new(Dataver::new_rand(&mut weak_rand)).adapt()),
        )
        // This handler serves no cluster. Only its `run` hook is used.
        .chain(
            |_, _| false,
            Async(SwitchEvents {
                endpoint_id: CENTRE_ENDPOINT_ID,
                edges: &CENTRE_EDGES,
            }),
        );

    let mut pt_buf = [0u8; PARTITION_TABLE_MAX_LEN];
    let mut flash = Flash::new(peripherals.FLASH, FlashConfig::default()).unwrap();
    let mut store = persistent_store(&mut flash, &mut pt_buf);
    stack.startup(&crypto, &mut store).await.unwrap();

    stack
        .matter()
        .transport()
        .set_icd_fast_poll_interval(RETRY_BOOST_MS);

    if stack.matter().has_fabrics() {
        info!("Commissioned. To erase the Matter state, hold BUT1 (GPIO9) for {RESET_SECS} s");
    }

    {
        let kv = stack.matter().kv(&mut store);

        let mut matter = pin!(stack.run_thread(
            EmbassyThread::new(
                EspThreadRadio::new(peripherals.IEEE802154, peripherals.BT),
                crypto.rand().unwrap(),
                ieee_eui64,
                &kv,
                stack,
                true, // Use a random BLE address.
            ),
            &crypto,
            (NODE, &handler),
            &kv,
            (),
        ));

        let mut reset = pin!(wait_reset_hold(Input::new(
            peripherals.GPIO9,
            InputConfig::default().with_pull(Pull::Up),
        )));

        if let Either::First(result) = select(&mut matter, &mut reset).await {
            panic!("The Matter stack stopped: {result:?}");
        }
    }

    warn!("Erasing the Matter state");
    stack.reset(&crypto, (NODE, &handler), store).await.unwrap();
    warn!("Restarting");
    esp_hal::system::software_reset()
}

/// The basic information of the device.
///
/// The session active interval (SAI) is 2 s, not the default of 300 ms. The
/// controller then waits longer before it retransmits to the device. The
/// reason is the same as for [`RETRY_BOOST_MS`].
const BASIC_INFO: BasicInfoConfig = BasicInfoConfig {
    sai: Some(2000),
    ..TEST_DEV_DET
};

/// The Matter node: the root endpoint and the light.
const NODE: Node = Node {
    endpoints: &[
        root_endpoint!(thread, thread_diag(mle_counts, mac_counts)),
        Endpoint::new(
            LIGHT_ENDPOINT_ID,
            devices!(DEV_TYPE_ON_OFF_LIGHT),
            clusters!(desc::DescHandler::CLUSTER, TestOnOffDeviceLogic::CLUSTER),
        ),
        Endpoint::new(
            CENTRE_ENDPOINT_ID,
            devices!(DEV_TYPE_GENERIC_SWITCH),
            clusters!(desc::DescHandler::CLUSTER, SwitchHandler::CLUSTER),
        ),
    ],
};

/// The Switch cluster of a momentary button.
///
/// The button has two positions: 0 is released and 1 is pressed. The
/// cluster always reports position 0. [`SwitchEvents`] sends the presses as
/// events.
struct SwitchHandler {
    dataver: Dataver,
}

impl SwitchHandler {
    const fn new(dataver: Dataver) -> Self {
        Self { dataver }
    }

    const fn adapt(self) -> switch::HandlerAdaptor<Self> {
        switch::HandlerAdaptor(self)
    }
}

impl switch::ClusterHandler for SwitchHandler {
    /// A momentary switch that reports releases and long presses. The Switch
    /// cluster allows `ShortRelease` only with the release feature (MSR), and
    /// `LongPress` and `LongRelease` only with the long-press feature (MSL).
    const CLUSTER: Cluster<'static> = switch::FULL_CLUSTER
        .with_features(
            SwitchFeature::MOMENTARY_SWITCH
                .union(SwitchFeature::MOMENTARY_SWITCH_RELEASE)
                .union(SwitchFeature::MOMENTARY_SWITCH_LONG_PRESS)
                .bits(),
        )
        .with_attrs(with!(required));

    fn dataver(&self) -> u32 {
        self.dataver.get()
    }

    fn dataver_changed(&self) {
        self.dataver.changed();
    }

    fn number_of_positions(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(2)
    }

    fn current_position(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(0)
    }
}

/// Sends the Switch events of one button.
///
/// The `run` hook reads the contact changes from `edges`, gives them to a
/// [`Button`], and emits the events that it returns on `endpoint_id`.
struct SwitchEvents {
    endpoint_id: u16,
    edges: &'static EdgeQueue,
}

impl SwitchEvents {
    async fn run_events(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        let mut button = Button::new(LONG_PRESS_MS);
        loop {
            let event = if let Some(deadline) = button.deadline() {
                let timeout = Timer::at(Instant::from_millis(deadline));
                match select(self.edges.receive(), timeout).await {
                    Either::First(edge) => apply(&mut button, edge),
                    Either::Second(()) => button.expire(Instant::now().as_millis()),
                }
            } else {
                apply(&mut button, self.edges.receive().await)
            };
            if let Some(event) = event {
                self.emit(&ctx, event);
            }
        }
    }

    fn emit(&self, ctx: &impl HandlerContext, event: SwitchEvent) {
        let endpoint_id = self.endpoint_id;
        let result = match event {
            SwitchEvent::InitialPress => {
                switch::InitialPress::emit_for(ctx, endpoint_id, |b| b.new_position(1)?.end())
            }
            SwitchEvent::LongPress => {
                switch::LongPress::emit_for(ctx, endpoint_id, |b| b.new_position(1)?.end())
            }
            SwitchEvent::ShortRelease => {
                switch::ShortRelease::emit_for(ctx, endpoint_id, |b| b.previous_position(1)?.end())
            }
            SwitchEvent::LongRelease => {
                switch::LongRelease::emit_for(ctx, endpoint_id, |b| b.previous_position(1)?.end())
            }
        };
        match result {
            Ok(number) => info!("endpoint {endpoint_id}: emitted {event:?} (event {number})"),
            Err(error) => warn!("endpoint {endpoint_id}: could not emit {event:?}: {error:?}"),
        }
    }
}

/// Gives one contact change to the button.
const fn apply(button: &mut Button, edge: Edge) -> Option<SwitchEvent> {
    if edge.pressed {
        button.press(edge.at_ms)
    } else {
        button.release(edge.at_ms)
    }
}

impl Handler for SwitchEvents {
    fn read(&self, _ctx: impl ReadContext, _reply: impl ReadReply) -> Result<(), Error> {
        Err(ErrorCode::AttributeNotFound.into())
    }

    fn bump_dataver(&self, _ctx: impl MatchContext) {}

    fn run(&self, ctx: impl HandlerContext) -> impl Future<Output = Result<(), Error>> + MaybeSend {
        self.run_events(ctx)
    }
}

impl NonBlockingHandler for SwitchEvents {}

/// Returns a key-value store on the NVS partition of the flash.
fn persistent_store<'a>(
    flash: &'a mut Flash<'static, Blocking>,
    pt_buf: &'a mut [u8; PARTITION_TABLE_MAX_LEN],
) -> impl KvBlobStore + 'a {
    let pt = read_partition_table(flash, pt_buf).unwrap();
    let nvs = pt
        .find_partition(PartitionType::Data(DataPartitionSubType::Nvs))
        .unwrap()
        .unwrap();
    let len = nvs.len();
    info!(
        "The Matter state is in partition \"{}\" at {:#x}..{:#x}",
        nvs.label_as_str(),
        nvs.offset(),
        nvs.offset() + len
    );
    // The offsets in the region start at 0.
    let region = nvs.as_flash_region(flash).unwrap();
    SeqMapKvBlobStore::new(BlockingAsync::new(region), 0..len)
}

/// Returns when BUT1 stays pressed for [`RESET_SECS`] seconds.
async fn wait_reset_hold(mut pin: Input<'_>) {
    loop {
        pin.wait_for_low().await;
        Timer::after(Duration::from_millis(50)).await;
        if pin.is_low() {
            warn!("BUT1 is pressed. Hold it for {RESET_SECS} s to erase the Matter state");
            let held = select(
                pin.wait_for_high(),
                Timer::after(Duration::from_secs(RESET_SECS)),
            );
            if matches!(held.await, Either::Second(())) {
                return;
            }
        }
    }
}

/// Starts one task for each button and one task for the wheel.
fn spawn_inputs(
    spawner: Spawner,
    buttons: [(&'static str, AnyPin<'static>); 5],
    wheel_a: AnyPin<'static>,
    wheel_b: AnyPin<'static>,
) {
    for (name, pin) in buttons {
        let edges = (name == "centre").then_some(&CENTRE_EDGES);
        spawner.spawn(button(name, pull_up(pin), edges).expect("spawn a button task"));
    }
    spawner.spawn(wheel(pull_up(wheel_a), pull_up(wheel_b)).expect("spawn the wheel task"));
}

fn pull_up(pin: AnyPin<'static>) -> Input<'static> {
    Input::new(pin, InputConfig::default().with_pull(Pull::Up))
}

/// Logs each press and release of one button, with the time held.
///
/// If `edges` is a queue, the task also sends each press and release to it.
/// If the queue is full, the task drops the change and logs a warning.
#[embassy_executor::task(pool_size = 5)]
async fn button(name: &'static str, mut input: Input<'static>, edges: Option<&'static EdgeQueue>) {
    let send = |pressed: bool, at: Instant| {
        let edge = Edge {
            pressed,
            at_ms: at.as_millis(),
        };
        if let Some(Err(_)) = edges.map(|queue| queue.try_send(edge)) {
            warn!("{name}: the edge queue is full, so a change is lost");
        }
    };
    loop {
        wait_stable(&mut input, Level::Low).await;
        let pressed = Instant::now();
        info!("{name}: pressed");
        send(true, pressed);
        wait_stable(&mut input, Level::High).await;
        info!(
            "{name}: released after {} ms",
            pressed.elapsed().as_millis()
        );
        send(false, Instant::now());
    }
}

/// Waits until the input is at `level` and stays there for [`DEBOUNCE`].
async fn wait_stable(input: &mut Input<'static>, level: Level) {
    loop {
        match level {
            Level::Low => input.wait_for_low().await,
            Level::High => input.wait_for_high().await,
        }
        Timer::after(DEBOUNCE).await;
        if input.level() == level {
            return;
        }
    }
}

/// Logs each detent of the wheel, with a running position.
#[embassy_executor::task]
async fn wheel(mut a: Input<'static>, mut b: Input<'static>) {
    let mut decoder = Decoder::new(a.is_high(), b.is_high(), QUARTERS_PER_DETENT);
    let mut position: i32 = 0;
    loop {
        select(a.wait_for_any_edge(), b.wait_for_any_edge()).await;
        let delta = match (decoder.update(a.is_high(), b.is_high()), REVERSE) {
            (None, _) => continue,
            (Some(Step::Clockwise), false) | (Some(Step::Anticlockwise), true) => 1,
            (Some(Step::Anticlockwise), false) | (Some(Step::Clockwise), true) => -1,
        };
        position += delta;
        let direction = if delta > 0 {
            "clockwise"
        } else {
            "anticlockwise"
        };
        info!("wheel: {direction}, position {position}");
    }
}
