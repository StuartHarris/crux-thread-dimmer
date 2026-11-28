//! Firmware of the dimmer on the Olimex ESP32-H2-DevKit-LiPo.
//!
//! The firmware is a Matter device on Thread. It has these endpoints
//! (`logic::shell::endpoint_id`):
//!
//! - Endpoint 1: not used.
//! - Endpoints 2 to 6: a Generic Switch for each button, in the order centre,
//!   up, down, left and right. Each switch sends the Switch events
//!   `InitialPress`, `LongPress`, `ShortRelease` and `LongRelease`, and
//!   reports its position in the `CurrentPosition` attribute.
//! - Endpoints 7 and 8: a Generic Switch for each direction of the wheel,
//!   clockwise and anticlockwise. Each switch is an action switch. It sends
//!   only `MultiPressComplete`: the count 1 at once for the first detent of
//!   a turn, then the number of detents in each batch. It does not send
//!   `InitialPress`, which the Matter specification makes mandatory, to save
//!   airtime.
//!
//! The Crux core (`shared`) decides the Switch events. Each button task
//! removes the bounce and sends the contact changes to [`INPUTS`]. The wheel
//! task sends each detent to [`INPUTS`]. The run hook of [`CoreLoop`] gives
//! the inputs to the core, runs the timers of the core, and does the jobs
//! that the core gives: it writes [`POSITIONS`] and emits the Switch events.
//!
//! The firmware keeps its Matter state and its Thread state in the NVS
//! partition of the flash. After a reset, the device joins Thread again
//! without a new commission. To erase the state, hold BUT1 (GPIO9) for
//! [`RESET_SECS`] seconds. The device then restarts and opens a new
//! commissioning window.
//!
//! The firmware also writes one log line for each press and release of the
//! five buttons, for each detent of the wheel and for each Switch event.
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

use core::cell::RefCell;
use core::future::Future;
use core::pin::pin;
use core::sync::atomic::{AtomicU8, Ordering};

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
use logic::quadrature::{Decoder, Step};
use logic::shell::{Job, Shell, endpoint_id};
use rs_matter_embassy::matter::crypto::{Crypto, Rng, default_crypto};
use rs_matter_embassy::matter::dm::clusters::basic_info::BasicInfoConfig;
use rs_matter_embassy::matter::dm::clusters::decl::switch::{
    self, ClusterHandler as _, Feature as SwitchFeature,
};
use rs_matter_embassy::matter::dm::clusters::desc::{self, ClusterHandler as _};
use rs_matter_embassy::matter::dm::devices::DEV_TYPE_GENERIC_SWITCH;
use rs_matter_embassy::matter::dm::devices::test::{
    DAC_PRIVKEY, TEST_BASIC_COMM, TEST_DEV_ATT, TEST_DEV_DET,
};
use rs_matter_embassy::matter::dm::endpoints::ROOT_ENDPOINT_ID;
use rs_matter_embassy::matter::dm::{
    Async, AsyncHandler, Cluster, Dataver, EmptyHandler, Endpoint, Handler, HandlerContext,
    MatchContext, Node, NonBlockingHandler, ReadContext, ReadReply,
};
use rs_matter_embassy::matter::error::{Error, ErrorCode};
use rs_matter_embassy::matter::persist::KvBlobStore;
use rs_matter_embassy::matter::utils::init::InitMaybeUninit;
use rs_matter_embassy::matter::utils::sync::MaybeSend;
use rs_matter_embassy::matter::{BasicCommData, clusters, devices, root_endpoint, with};
use rs_matter_embassy::persist::SeqMapKvBlobStore;
use rs_matter_embassy::rand::reseeding_csprng;
use rs_matter_embassy::stack::MatterStack;
use rs_matter_embassy::stack::wireless::BTP_BUMP_SIZE;
use rs_matter_embassy::wireless::esp::EspThreadRadio;
use rs_matter_embassy::wireless::{EmbassyThread, EmbassyThreadNetwork};
use shared::features::wheel::MAX_PRESSES;
use shared::{Button, Contact, Direction, Event, Switch, SwitchEmit, SwitchEvent};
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

/// The inputs from the button tasks and the wheel task to the core: the
/// contact changes after the bounce is removed, and the detents. Each input
/// has its time in milliseconds.
///
/// A fast turn of the wheel can fill the queue while the Matter stack works.
/// A lost detent changes only a count, but a lost contact change can leave a
/// button down. Thus the queue is large.
static INPUTS: Channel<CriticalSectionRawMutex, (Event, u64), 64> = Channel::new();

/// The position of each button, in the order of [`Button::ALL`]: 0 if the
/// button is up, 1 if it is down. [`CoreLoop`] writes it at each render of
/// the core, and [`SwitchHandler`] reads it for the `CurrentPosition`
/// attribute.
static POSITIONS: [AtomicU8; Button::COUNT] = [const { AtomicU8::new(0) }; Button::COUNT];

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
            (Button::Centre, peripherals.GPIO0.into()),
            (Button::Down, peripherals.GPIO1.into()),
            (Button::Right, peripherals.GPIO3.into()),
            (Button::Up, peripherals.GPIO13.into()),
            (Button::Left, peripherals.GPIO14.into()),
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
            |e, _| e == endpoint_id(Switch::Button(Button::Centre)),
            button_handlers(Button::Centre, &mut weak_rand),
        )
        .chain(
            |e, _| e == endpoint_id(Switch::Button(Button::Up)),
            button_handlers(Button::Up, &mut weak_rand),
        )
        .chain(
            |e, _| e == endpoint_id(Switch::Button(Button::Down)),
            button_handlers(Button::Down, &mut weak_rand),
        )
        .chain(
            |e, _| e == endpoint_id(Switch::Button(Button::Left)),
            button_handlers(Button::Left, &mut weak_rand),
        )
        .chain(
            |e, _| e == endpoint_id(Switch::Button(Button::Right)),
            button_handlers(Button::Right, &mut weak_rand),
        )
        .chain(
            |e, _| e == endpoint_id(Switch::Wheel(Direction::Clockwise)),
            wheel_handlers(&mut weak_rand),
        )
        .chain(
            |e, _| e == endpoint_id(Switch::Wheel(Direction::Anticlockwise)),
            wheel_handlers(&mut weak_rand),
        )
        // This handler serves no cluster. Only its `run` hook is used.
        .chain(|_, _| false, Async(CoreLoop::start()));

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

/// A Generic Switch endpoint for `switch`: the Descriptor cluster and the
/// Switch cluster of `handler`.
macro_rules! switch_endpoint {
    ($switch:expr, $handler:ty) => {
        Endpoint::new(
            endpoint_id($switch),
            devices!(DEV_TYPE_GENERIC_SWITCH),
            clusters!(desc::DescHandler::CLUSTER, <$handler>::CLUSTER),
        )
    };
}

/// The Matter node: the root endpoint, the five button switches and the two
/// wheel switches. Endpoint 1 is not used.
const NODE: Node = Node {
    endpoints: &[
        root_endpoint!(thread, thread_diag(mle_counts, mac_counts)),
        switch_endpoint!(Switch::Button(Button::Centre), SwitchHandler),
        switch_endpoint!(Switch::Button(Button::Up), SwitchHandler),
        switch_endpoint!(Switch::Button(Button::Down), SwitchHandler),
        switch_endpoint!(Switch::Button(Button::Left), SwitchHandler),
        switch_endpoint!(Switch::Button(Button::Right), SwitchHandler),
        switch_endpoint!(Switch::Wheel(Direction::Clockwise), WheelHandler),
        switch_endpoint!(Switch::Wheel(Direction::Anticlockwise), WheelHandler),
    ],
};

/// Returns the handlers of the Generic Switch endpoint of `button`: the
/// Descriptor and Switch clusters. The caller matches the endpoint.
fn button_handlers<R: Rng>(button: Button, rand: &mut R) -> impl AsyncHandler + use<R> {
    EmptyHandler
        .chain(
            |_, c| c == desc::DescHandler::CLUSTER.id,
            Async(desc::DescHandler::new(Dataver::new_rand(rand)).adapt()),
        )
        .chain(
            |_, c| c == SwitchHandler::CLUSTER.id,
            Async(SwitchHandler::new(Dataver::new_rand(rand), button).adapt()),
        )
}

/// The Switch cluster of one momentary button.
///
/// The button has two positions: 0 is released and 1 is pressed. The
/// `CurrentPosition` attribute reads the position from [`POSITIONS`].
/// [`CoreLoop`] sends the presses as events.
struct SwitchHandler {
    dataver: Dataver,
    button: Button,
}

impl SwitchHandler {
    const fn new(dataver: Dataver, button: Button) -> Self {
        Self { dataver, button }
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
        Ok(POSITIONS[self.button.index()].load(Ordering::Relaxed))
    }
}

/// Returns the handlers of a Generic Switch endpoint of the wheel: the
/// Descriptor and Switch clusters. The caller matches the endpoint.
fn wheel_handlers<R: Rng>(rand: &mut R) -> impl AsyncHandler + use<R> {
    EmptyHandler
        .chain(
            |_, c| c == desc::DescHandler::CLUSTER.id,
            Async(desc::DescHandler::new(Dataver::new_rand(rand)).adapt()),
        )
        .chain(
            |_, c| c == WheelHandler::CLUSTER.id,
            Async(switch::HandlerAdaptor(WheelHandler {
                dataver: Dataver::new_rand(rand),
            })),
        )
}

/// The Switch cluster of one direction of the wheel.
///
/// The switch is an action switch (AS) with multi-press (MSM). It sends only
/// `MultiPressComplete`. The count is 1 for the first detent of a turn, and
/// then the number of detents in each batch. It does not send
/// `InitialPress`, to save airtime. This is a deliberate difference from the
/// Matter specification, which makes `InitialPress` mandatory.
///
/// The Switch cluster does not allow the release feature (MSR) together with
/// AS. A detent does not hold the switch down, so `CurrentPosition` is
/// always 0.
struct WheelHandler {
    dataver: Dataver,
}

impl switch::ClusterHandler for WheelHandler {
    /// A momentary action switch with multi-press. `MultiPressMax` is
    /// optional in the cluster, so the attribute list adds it.
    const CLUSTER: Cluster<'static> = switch::FULL_CLUSTER
        .with_features(
            SwitchFeature::MOMENTARY_SWITCH
                .union(SwitchFeature::MOMENTARY_SWITCH_MULTI_PRESS)
                .union(SwitchFeature::ACTION_SWITCH)
                .bits(),
        )
        .with_attrs(with!(required; switch::AttributeId::MultiPressMax));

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

    fn multi_press_max(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(MAX_PRESSES)
    }
}

/// Runs the Crux core.
///
/// The handler owns the [`Shell`], and thus the core. It serves no cluster.
/// Its `run` hook gives the inputs from [`INPUTS`] to the core,
/// answers the timers of the core when they are due, and does the jobs.
///
/// The Matter stack can stop the `run` hook and start it again. For example,
/// the stack runs one interaction model while it commissions over BLE, and a
/// new one when it is on Thread. The shell is in the handler, not in the future of
/// the hook, so the core and its timers stay. The inputs wait in [`INPUTS`]
/// while the hook does not run.
struct CoreLoop {
    shell: RefCell<Shell>,
}

impl CoreLoop {
    /// Makes the core and sends it `Event::Start`.
    fn start() -> Self {
        let mut shell = Shell::new();
        // At the start each button is up, as in `POSITIONS`, so the jobs
        // are empty.
        let jobs = shell.send(Event::Start, now_ms());
        if !jobs.is_empty() {
            warn!("core: the start gave jobs before the Matter stack runs: {jobs:?}");
        }
        Self {
            shell: RefCell::new(shell),
        }
    }

    async fn run_core(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        loop {
            let jobs = self.shell.borrow_mut().expire(now_ms());
            do_jobs(&ctx, jobs);
            let next_due = self.shell.borrow().next_due();
            let input = if let Some(due) = next_due {
                match select(INPUTS.receive(), Timer::at(Instant::from_millis(due))).await {
                    Either::First(input) => Some(input),
                    Either::Second(()) => None,
                }
            } else {
                Some(INPUTS.receive().await)
            };
            if let Some((event, at_ms)) = input {
                let jobs = self.shell.borrow_mut().input(event, at_ms);
                do_jobs(&ctx, jobs);
            }
        }
    }
}

impl Handler for CoreLoop {
    fn read(&self, _ctx: impl ReadContext, _reply: impl ReadReply) -> Result<(), Error> {
        Err(ErrorCode::AttributeNotFound.into())
    }

    fn bump_dataver(&self, _ctx: impl MatchContext) {}

    fn run(&self, ctx: impl HandlerContext) -> impl Future<Output = Result<(), Error>> + MaybeSend {
        self.run_core(ctx)
    }
}

impl NonBlockingHandler for CoreLoop {}

/// Returns the time since the start of the device, in milliseconds.
fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// Does the jobs of the core, in order.
///
/// For a new position, the function writes [`POSITIONS`] first, then tells
/// the Matter stack that the `CurrentPosition` attribute changed. The stack
/// then changes the data version of the cluster and reports the attribute to
/// each subscription.
fn do_jobs(ctx: &impl HandlerContext, jobs: impl IntoIterator<Item = Job>) {
    for job in jobs {
        match job {
            Job::Moved { button, position } => {
                POSITIONS[button.index()].store(position, Ordering::Relaxed);
                ctx.notify_attr_changed(
                    endpoint_id(Switch::Button(button)),
                    SwitchHandler::CLUSTER.id,
                    switch::AttributeId::CurrentPosition as _,
                );
            }
            Job::Emit(emit) => emit_switch_event(ctx, emit),
        }
    }
}

/// Emits a Switch event on the endpoint of its switch.
fn emit_switch_event(ctx: &impl HandlerContext, emit: SwitchEmit) {
    let SwitchEmit { switch, event } = emit;
    let endpoint_id = endpoint_id(switch);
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
        SwitchEvent::MultiPressComplete { count } => {
            switch::MultiPressComplete::emit_for(ctx, endpoint_id, |b| {
                b.previous_position(1)?
                    .total_number_of_presses_counted(count)?
                    .end()
            })
        }
    };
    match result {
        Ok(number) => info!("endpoint {endpoint_id}: emitted {event:?} (event {number})"),
        Err(error) => warn!("endpoint {endpoint_id}: could not emit {event:?}: {error:?}"),
    }
}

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
    buttons: [(Button, AnyPin<'static>); Button::COUNT],
    wheel_a: AnyPin<'static>,
    wheel_b: AnyPin<'static>,
) {
    for (button, pin) in buttons {
        spawner.spawn(button_task(button, pull_up(pin)).expect("spawn a button task"));
    }
    spawner.spawn(wheel(pull_up(wheel_a), pull_up(wheel_b)).expect("spawn the wheel task"));
}

fn pull_up(pin: AnyPin<'static>) -> Input<'static> {
    Input::new(pin, InputConfig::default().with_pull(Pull::Up))
}

/// Sends each change of the contact of one button to [`INPUTS`], and logs
/// it with the time held.
///
/// If the queue is full, the task drops the change and logs a warning.
#[embassy_executor::task(pool_size = 5)]
async fn button_task(button: Button, mut input: Input<'static>) {
    let send = |contact: Contact| {
        if INPUTS
            .try_send((Event::Button { button, contact }, now_ms()))
            .is_err()
        {
            warn!("{button:?}: the input queue is full, so a change is lost");
        }
    };
    loop {
        wait_stable(&mut input, Level::Low).await;
        let pressed = Instant::now();
        info!("{button:?}: pressed");
        send(Contact::Closed);
        wait_stable(&mut input, Level::High).await;
        info!(
            "{button:?}: released after {} ms",
            pressed.elapsed().as_millis()
        );
        send(Contact::Open);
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

/// Sends each detent of the wheel to [`INPUTS`] with its time, and logs it.
/// The task corrects the direction for the wiring ([`REVERSE`]).
///
/// If the queue is full, the task drops the detent and logs a warning.
#[embassy_executor::task]
async fn wheel(mut a: Input<'static>, mut b: Input<'static>) {
    let mut decoder = Decoder::new(a.is_high(), b.is_high(), QUARTERS_PER_DETENT);
    loop {
        select(a.wait_for_any_edge(), b.wait_for_any_edge()).await;
        let direction = match (decoder.update(a.is_high(), b.is_high()), REVERSE) {
            (None, _) => continue,
            (Some(Step::Clockwise), false) | (Some(Step::Anticlockwise), true) => {
                Direction::Clockwise
            }
            (Some(Step::Anticlockwise), false) | (Some(Step::Clockwise), true) => {
                Direction::Anticlockwise
            }
        };
        info!("wheel: {direction:?}");
        if INPUTS
            .try_send((Event::Wheel(direction), now_ms()))
            .is_err()
        {
            warn!("wheel: the input queue is full, so a detent is lost");
        }
    }
}
