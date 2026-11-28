# crux-thread-dimmer

A battery wall dimmer that is a Matter device on Thread. The hardware is an
Olimex ESP32-H2-DevKit-LiPo and an Adafruit ANO wheel (5221 breakout). The
behaviour is in a [Crux](https://github.com/redbadger/crux) core, so it runs
in tests on the host.

This repository is at an early stage. The core decides the Matter Switch
events of the five buttons and of the wheel.

## Matter endpoints

| Endpoint | Device type | Contents |
|----------|-------------|----------|
| 0 | Root node | The root clusters and the Thread clusters. |
| 1 | | Not used. Thus the button switches keep the endpoints 2 to 6. |
| 2 | Generic Switch | The centre button. |
| 3 | Generic Switch | The up button. |
| 4 | Generic Switch | The down button. |
| 5 | Generic Switch | The left button. |
| 6 | Generic Switch | The right button. |
| 7 | Generic Switch | The wheel, clockwise. |
| 8 | Generic Switch | The wheel, anticlockwise. |

### Buttons

Each button switch is a momentary switch with the features MS, MSR and MSL.
It sends these Switch events:

- `InitialPress` when the button goes down.
- `LongPress` when the button stays down for 500 ms.
- `ShortRelease` when the button goes up before the long press.
- `LongRelease` when the button goes up after the long press.

The `CurrentPosition` attribute is 1 while the button is down and 0 while it
is up. A subscription gets each change. Each button is independent, so two
buttons can be down at the same time. The button switches do not send
multi-press events.

### Wheel

Each wheel switch is a momentary switch with the features MS, MSM and AS
(action switch). Its `MultiPressMax` attribute is 8. Each detent of the wheel
is one press of the switch of its direction.

A turn is a sequence of detents in one direction, with less than 150 ms
between two detents. The switch sends the first detent of a turn at once, as
one `MultiPressComplete` event with the count 1. Thus each turn starts with a
`multi_press_1` event, and the controller can change the light without a
delay.

The core collects the detents that follow in the same turn into batches. At
the end of a batch, the switch sends one `MultiPressComplete` event with the
number of detents. One event for a batch uses less airtime on the Thread mesh
than one event for each detent. A batch ends when one of these occurs:

- No detent comes for 150 ms. This also ends the turn.
- 300 ms pass after the first detent of the batch.
- The batch gets its eighth detent.
- A detent comes in the other direction. That detent starts a new turn, so
  the switch sends it at once.

After the end of a batch by time or by count, the turn continues. The next
detent opens a new batch, and the switch does not send it at once.

Thus a long turn gives an event at regular intervals while the wheel turns.
The Matter integration of Home Assistant shows the events as the event types
`multi_press_1` to `multi_press_8`. The `CurrentPosition` attribute of a
wheel switch is always 0.

The wheel switches do not send `InitialPress`. This is a deliberate
difference from the Matter specification, which makes `InitialPress`
mandatory for a momentary switch, also with AS. The difference halves the
events of a batch. Home Assistant ignores `InitialPress` from a switch with
MSM.

## Layout

| Path | Contents |
|------|----------|
| `shared/` | The Crux core (`shared` crate). It has no I/O and builds without std. It has the press policy of the buttons (`features/buttons`), the batch policy of the wheel (`features/wheel`) and the switch capability (`capabilities/switch.rs`). |
| `firmware/logic/` | The parts of the firmware shell with no hardware dependency. Its tests run on the host. It has the quadrature decoder and the shell logic (`shell.rs`). The shell logic owns the core, runs its timers and turns its effects into Matter jobs. |
| `firmware/` | The ESP32-H2 firmware (`dimmer-firmware` crate). It is a Matter device on Thread (rs-matter-embassy, esp-hal, Embassy). It reads the buttons and the wheel, runs the core, and does the Matter jobs. It has its own workspace and its own nightly toolchain. |

## Wiring

All the wheel pins go to header J1. COMA and COMB go to GND (J1 pin 13 or 15).

| ANO pin | Function | GPIO | J1 pin |
|---------|----------|------|--------|
| ENCA    | wheel A  | 4    | 9      |
| ENCB    | wheel B  | 5    | 10     |
| SW1     | centre   | 0    | 3      |
| SW2     | down     | 1    | 4      |
| SW3     | right    | 3    | 6      |
| SW4     | up       | 13   | 7      |
| SW5     | left     | 14   | 8      |

The breakout pins, in order from one end of the header to the other, are
COMB, SW5, SW4, SW3, SW2, ENC, COMA, ENC, SW1. This order was found by test,
not from the silkscreen. The two encoder contacts are either side of COMA.
With this wiring, the firmware sets `REVERSE = true` so that a clockwise turn
gives a clockwise detent. Each detent of the wheel is 2 quadrature transitions
(`QUARTERS_PER_DETENT = 2`).

Do not use GPIO2 (`BAT_SENS`), GPIO8 (`LED1`), GPIO9 (`BUT1`), GPIO12 and
GPIO22 (Qwiic I2C), GPIO25 (`PWR_SENS`) or GPIO23 and GPIO24 (UART0).

## Prerequisites

The Matter stack compiles mbedTLS and OpenThread from C source, so it needs
`cmake` and `clang`. On macOS, install the tools once:

```sh
brew install cmake llvm
cargo install cargo-nextest espflash --locked
```

On Linux, install `cmake`, `clang` and `libclang-dev` from the package manager
of your distribution.

The host workspace uses the stable toolchain. The firmware uses a pinned
nightly toolchain (`firmware/rust-toolchain.toml`). `rustup` installs each
toolchain, with its components and targets, when you first build. To see
which tools are missing, run `just doctor`.

The CI workflow (`.github/workflows/ci.yaml`) runs the same recipes on each
pull request and on each push to `main`. It uses
[kache](https://github.com/kunobi-ninja/kache) to cache the compiled crates.

## Build and run

| Command | Action |
|---------|--------|
| `just dev` | Format, check, build and test the host workspace. |
| `just check` | Check the formatting, the types and the lints. Check that the core builds without std for the device target. |
| `just test` | Run the host tests. |
| `just firmware build` | Build the firmware (release, `--locked`). |
| `just firmware clippy` | Run clippy on the firmware. |
| `just firmware flash` | Flash the board and show the log. Connect the USB1 port. |
| `just firmware monitor` | Show the log without a flash. |

`firmware/Cargo.lock` pins the dependencies to the revisions that were
reviewed on 2026-11-28. Always build the firmware with `--locked`.

## Commission and reset

The firmware keeps its Matter state and its Thread state in the `nvs`
partition of the flash. A reset, a power cycle or a new flash of the app
keeps the state.

1. Before the first flash on a new board, run `just firmware erase-nvs`.
2. Run `just firmware flash`. The log shows the pairing code.
3. In your Matter controller, add a Matter device with the pairing code.

To erase the Matter state, hold BUT1 (GPIO9) for 3 s. The device restarts and
opens a new commissioning window.

The device uses the test attestation certificate of rs-matter. The Matter
server of Home Assistant accepts it only with test-net DCL enabled
(`ENABLE_TEST_NET_DCL=true`).

## Licence

All crates in this repository have the licence MIT or Apache-2.0, at your
option. Refer to [`LICENSE-MIT`](LICENSE-MIT) and
[`LICENSE-APACHE`](LICENSE-APACHE).

Unless you explicitly state otherwise, any contribution that you intentionally
submit for inclusion in the work, as the Apache-2.0 licence defines it, has the
licence MIT or Apache-2.0, as above, with no additional terms or conditions.
