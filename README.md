# BLE Proximity Monitoring System — STM32 (Rust / Embassy)

Two STM32 Nucleo-U545RE-Q boards that communicate over Bluetooth Low Energy. When they move
apart beyond BLE range (~20–30 m), the main board (**Base**) triggers an audible alarm and
shows the status on an OLED display.

**Author:** Moise Ioan-Vlad · **Course:** Microprocessor Programming, UPB · **Year:** 2026

## Hardware

| Component | Qty | Role |
|---|---|---|
| STM32 Nucleo-U545RE-Q | 2 | Main microcontrollers |
| BLE module CC41-A (BT05 v6.1 firmware) | 2 | Bluetooth communication |
| OLED SSD1306 128×64 I2C | 1 | Status display on Base |
| Passive buzzer 3.3V | 1 | Audible alarm |
| Buttons | 2 | ACK alarm / pause / mode switch |

**Base pinout:** LPUART1 TX/RX on PA2/PA3 (CC41-A), I2C1 on PB6/PB7 (OLED), TIM1 CH1 PWM on
PA8 (buzzer), PC6/PC7 (buttons). **Wrist pinout:** LPUART1 TX/RX on PA2/PA3 (CC41-A).
BLE module VCC = 5V.

## Software stack

- **Rust + Embassy** — async embedded framework
- **probe-rs** — flashing & debugging
- **defmt + defmt-rtt** — efficient logging over SWD

Two separate firmware projects: `stm32u5_proximity/` (Base) and `stm32u5_emitator/` (Wrist).

## How it works

Originally I planned to use **RSSI** to estimate distance, but the modules (BT05 v6.1, an
HM-10 clone) don't support `AT+RSSI?`, and two BT05 modules link at the BLE level without
actually transferring serial data between them (a known clone limitation).

Final approach: **passive BLE scan detection**.

1. The **Wrist** configures its module as **Slave** and continuously advertises its MAC
   (`EC11276D2CDA`) and name `WRIST`.
2. The **Base** configures its module as **Master** and periodically sends `AT+INQ` (BLE scan).
3. The Master returns the list of MACs seen in that scan.
4. The Base looks for the Wrist's MAC: present → in range; missing across several consecutive
   scans → assumed out of range → alarm.

## System states (OLED)

- **SEARCHING FOR BASE** — at startup, until the Wrist is first seen.
- **IN RANGE: OK** — recently detected (also shows "last seen: Xs").
- **!! OUT OF RANGE !!** — not seen in recent scans → buzzer ON.

The top line also shows the current mode: `Proximity NORMAL` / `Proximity SENSITIVE`.

## Operating modes

| Mode | Alarm threshold | Latency | Use |
|---|---|---|---|
| **NORMAL** (default) | 3 consecutive missed scans | ~24 s | Daily use — filters false alarms |
| **SENSITIVE** | 1 missed scan | ~8 s | Testing / fast reaction |

The 3-miss debounce in NORMAL is needed because BT05 modules report only the first 5 devices
seen per scan; in crowded RF environments the Wrist can get bumped off the list even when in
range. Debouncing avoids false alarms.

## Buttons

| Button | Short press | Long press (≥800 ms) |
|---|---|---|
| **BTN1** (PC6) | ACK alarm (stop buzzer) | Toggle NORMAL ↔ SENSITIVE |
| **BTN2** (PC7) | Pause / resume system | — |

In PAUSE, the alarm is suppressed and the OLED shows `*** PAUZA ***`.

## Build & flash

Per board, from its folder:
```bash
cd stm32u5_proximity     # or stm32u5_emitator
cargo run --release
```
Requires `probe-rs` installed and the board attached via USB (on Windows + WSL, attach with
`usbipd`). defmt logs appear in the terminal running `cargo run`.

## Engineering challenges solved

1. **"HM-10" modules were actually CC41-A / BT05 v6.1** — different AT syntax (mandatory
   `\r\n` terminator; `INQ` + `CONN<index>` workflow instead of `AT+CON<MAC>`).
2. **ST-Link VCP on the Nucleo-U545RE-Q sits on USART1 (PA9/PA10)** — exactly where the BLE
   module was first wired. Moved the module to LPUART1 (PA2/PA3) to free USART1 for serial debug.
3. **Two BT05 v6.1 modules don't transfer serial data peer-to-peer** — they link at BLE level
   but the GATT serial pipe doesn't auto-activate; this is why the design moved from
   "RSSI + serial bridge" to passive BLE scanning.
4. **Sporadic OLED init failures** — fixed with a 300 ms boot delay + 5 retries (300 ms apart)
   and an I2C diagnostic scan.
5. **Occasional missed detection even when nearby** — the Master reports only the first 5
   devices per scan; fixed with the 3-miss debounce + `AT+POWE=3` (max TX power) on the Wrist.

## Known limitations

- Only the Base alarms (it has the buzzer + OLED); the Wrist can't know it's out of range
  because BT05 modules don't send data back to it.
- Detection depends on the RF environment — crowded rooms lower per-scan hit rate (NORMAL
  mode compensates via debounce).
- Effective BLE range: ~5–10 m through walls, ~20–30 m in open space.
