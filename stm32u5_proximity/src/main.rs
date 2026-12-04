#![no_std]
#![no_main]

use defmt::{info, warn};
use embassy_executor::Spawner;
use embassy_stm32::{
    bind_interrupts,
    gpio::{Input, Pull},
    i2c::{self, I2c},
    peripherals,
    time::Hertz,
    timer::{
        simple_pwm::{PwmPin, SimplePwm},
        Channel,
    },
    usart::{self, BufferedUart, Config as UartConfig},
};
use embassy_sync::{blocking_mutex::raw::ThreadModeRawMutex, signal::Signal};
use embassy_time::{Duration, Timer};
use embedded_hal::Pwm;
use heapless::String;
use {defmt_rtt as _, panic_probe as _};

const DISTANCE_THRESHOLD: f32 = 20.0;
const RSSI_AT_1M: f32 = -55.0;
const PATH_LOSS_EXPONENT: f32 = 1.8;

static mut TX_BUF: [u8; 64] = [0u8; 64];
static mut RX_BUF: [u8; 256] = [0u8; 256];

static DISTANCE_SIGNAL: Signal<ThreadModeRawMutex, f32> = Signal::new();
static ALARM_SIGNAL: Signal<ThreadModeRawMutex, bool> = Signal::new();
static PAUSED_SIGNAL: Signal<ThreadModeRawMutex, bool> = Signal::new();

bind_interrupts!(struct Irqs {
    USART1  => usart::BufferedInterruptHandler<peripherals::USART1>;
    I2C1_EV => i2c::EventInterruptHandler<peripherals::I2C1>;
    I2C1_ER => i2c::ErrorInterruptHandler<peripherals::I2C1>;
});

fn rssi_to_distance(rssi: f32) -> f32 {
    let exponent = (RSSI_AT_1M - rssi) / (10.0 * PATH_LOSS_EXPONENT);
    libm::powf(10.0, exponent)
}

// Task Bluetooth
#[embassy_executor::task]
async fn bluetooth_task(mut uart: BufferedUart<'static>) {
    use embedded_io_async::{Read, Write};

    let mut buf = [0u8; 64];
    let mut rssi_window = [-70.0f32; 5];
    let mut window_idx = 0usize;

    // Initializare HM-10 Master 
    Timer::after(Duration::from_millis(500)).await; // asteapta HM-10 sa porneasca

    // Afla adresa MAC a acestui modul (pentru debug)
    let _ = uart.write_all(b"AT+ADDR?").await;
    Timer::after(Duration::from_millis(200)).await;
    let n = uart.read(&mut buf).await.unwrap_or(0);
    if n > 0 { info!("Adresa MAC baza: {=[u8]:a}", &buf[..n]); }

    // Seteaza modul Master
    let _ = uart.write_all(b"AT+ROLE1").await;
    Timer::after(Duration::from_millis(200)).await;

    // Reseteaza pentru a aplica ROLE1
    let _ = uart.write_all(b"AT+RESET").await;
    Timer::after(Duration::from_millis(500)).await;

    info!("HM-10 initializat ca Master. Astept adresa MAC a emitatorului...");
    // ─────────────────────────────────────────────────────────────────────

    loop {
        let _ = uart.write_all(b"AT+RSSI?").await;
        Timer::after(Duration::from_millis(200)).await;

        let n = match embassy_time::with_timeout(
            Duration::from_millis(100),
            uart.read(&mut buf),
        ).await {
            Ok(Ok(n)) => n,
            _ => { warn!("BT: timeout"); 0 }
        };

        if n > 0 {
            if let Some(rssi_val) = parse_rssi(&buf[..n]) {
                info!("RSSI: {} dBm", rssi_val);
                rssi_window[window_idx] = rssi_val;
                window_idx = (window_idx + 1) % rssi_window.len();
                let avg = rssi_window.iter().sum::<f32>() / rssi_window.len() as f32;
                let dist = rssi_to_distance(avg);
                info!("Distanta: {} m", dist);
                DISTANCE_SIGNAL.signal(dist);
                ALARM_SIGNAL.signal(dist > DISTANCE_THRESHOLD);
            }
        }
        Timer::after(Duration::from_millis(300)).await;
    }
}

fn parse_rssi(data: &[u8]) -> Option<f32> {
    let s = core::str::from_utf8(data).ok()?;
    let idx = s.find("RSSI:")?;
    let after = &s[idx + 5..];
    let end = after
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(after.len());
    parse_i32(&after[..end]).map(|v| v as f32)
}

fn parse_i32(s: &str) -> Option<i32> {
    let mut result: i32 = 0;
    let mut negative = false;
    let mut chars = s.chars();
    match chars.next()? {
        '-' => negative = true,
        c if c.is_ascii_digit() => result = (c as i32) - ('0' as i32),
        _ => return None,
    }
    for c in chars {
        if c.is_ascii_digit() {
            result = result * 10 + ((c as i32) - ('0' as i32));
        } else { break; }
    }
    Some(if negative { -result } else { result })
}

// Task Display
// I2c
// Blocking + NormalMode e tipul returnat de new_blocking
#[embassy_executor::task]
async fn display_task(
    i2c_bus: I2c<'static, embassy_stm32::mode::Blocking, embassy_stm32::i2c::Master>,
) {
    use embedded_graphics::{
        mono_font::{ascii::FONT_6X10, MonoTextStyleBuilder},
        pixelcolor::BinaryColor,
        prelude::*,
        text::{Baseline, Text},
    };
    use ssd1306::{prelude::*, I2CDisplayInterface, Ssd1306};

    let interface = I2CDisplayInterface::new(i2c_bus);
    let mut display = Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
        .into_buffered_graphics_mode();
    if display.init().is_err() { warn!("OLED init failed!"); return; }
    if display.flush().is_err() { warn!("OLED flush failed!"); return; }

    let text_style = MonoTextStyleBuilder::new()
        .font(&FONT_6X10)
        .text_color(BinaryColor::On)
        .build();

    let mut last_distance = 0.0f32;
    let mut system_paused = false;

    loop {
        if let Some(p) = PAUSED_SIGNAL.try_take() { system_paused = p; }
        if let Some(d) = DISTANCE_SIGNAL.try_take() { last_distance = d; }

        display.clear_buffer();

        Text::with_baseline("Proximity System", Point::new(0, 0), text_style, Baseline::Top)
            .draw(&mut display).unwrap();

        if system_paused {
            Text::with_baseline("*** PAUZA ***", Point::new(0, 16), text_style, Baseline::Top)
                .draw(&mut display).unwrap();
            Text::with_baseline("Apasa BTN2", Point::new(0, 28), text_style, Baseline::Top)
                .draw(&mut display).unwrap();
            Text::with_baseline("pentru repornire", Point::new(0, 40), text_style, Baseline::Top)
                .draw(&mut display).unwrap();
        } else {
            let mut dist_str: String<32> = String::new();
            let dist_int = last_distance as u32;
            let dist_dec = ((last_distance - dist_int as f32) * 10.0) as u32;
            let _ = core::fmt::write(
                &mut dist_str,
                format_args!("Dist: {}.{} m", dist_int, dist_dec),
            );
            Text::with_baseline(dist_str.as_str(), Point::new(0, 16), text_style, Baseline::Top)
                .draw(&mut display).unwrap();

            let status = if last_distance > DISTANCE_THRESHOLD {
                "!! ALARMA !!"
            } else {
                "In raza - OK"
            };
            Text::with_baseline(status, Point::new(0, 32), text_style, Baseline::Top)
                .draw(&mut display).unwrap();

            Text::with_baseline("BTN1=Reset BTN2=Pauza", Point::new(0, 50), text_style, Baseline::Top)
                .draw(&mut display).unwrap();
        }

        display.flush().unwrap();
        Timer::after(Duration::from_millis(100)).await;
    }
}

// Task Alarma
#[embassy_executor::task]
async fn alarm_task(
    mut pwm: SimplePwm<'static, peripherals::TIM1>,
    btn1: Input<'static>,
    btn2: Input<'static>,
) {
    let max_duty = Pwm::get_max_duty(&pwm);
    let mut alarm_active = false;
    let mut alarm_acked = false;
    let mut system_paused = false;
    let mut btn2_was_low = false;

    loop {
        let btn2_now_low = btn2.is_low();
        if !btn2_now_low && btn2_was_low {
            system_paused = !system_paused;
            PAUSED_SIGNAL.signal(system_paused);
            if system_paused {
                info!("Sistem PAUZA");
                alarm_active = false;
                alarm_acked = false;
                Pwm::disable(&mut pwm, Channel::Ch1);
            } else {
                info!("Sistem ACTIV");
            }
        }
        btn2_was_low = btn2_now_low;

        if system_paused {
            Timer::after(Duration::from_millis(50)).await;
            continue;
        }

        if let Some(alarm) = ALARM_SIGNAL.try_take() {
            if !alarm { alarm_acked = false; }
            alarm_active = alarm;
        }

        if btn1.is_low() {
            if alarm_active {
                alarm_acked = true;
                info!("Alarma resetata");
            }
            Timer::after(Duration::from_millis(200)).await;
        }

        if alarm_active && !alarm_acked {
            Pwm::set_duty(&mut pwm, Channel::Ch1, max_duty / 2);
            Pwm::enable(&mut pwm, Channel::Ch1);
            Timer::after(Duration::from_millis(200)).await;
            Pwm::disable(&mut pwm, Channel::Ch1);
            Timer::after(Duration::from_millis(200)).await;
        } else {
            Pwm::disable(&mut pwm, Channel::Ch1);
            Timer::after(Duration::from_millis(50)).await;
        }
    }
}

// MAIN
#[embassy_executor::main]
async fn main(spawner: Spawner) {
    use embassy_stm32::rcc::*;
    let mut config = embassy_stm32::Config::default();
    config.rcc.msis = Some(MSIRange::RANGE_48MHZ);
    config.rcc.sys = Sysclk::MSIS;
    let p = embassy_stm32::init(config);
    info!("Proximity Base Station pornit!");

    // UART1
    let mut uart_config = UartConfig::default();
    uart_config.baudrate = 9600;
    let uart = unsafe {
        BufferedUart::new(
            p.USART1,
            p.PA10,      // RX- HM-10 TXD
            p.PA9,       // TX- HM-10 RXD
            &mut TX_BUF,
            &mut RX_BUF,
            Irqs,
            uart_config,
        )
        .unwrap()
    };

    // I2C1 blocking
    let mut i2c_config = i2c::Config::default();
    i2c_config.frequency = Hertz(100_000);
    let mut i2c = I2c::new_blocking(
        p.I2C1,
        p.PB6,
        p.PB7,
        i2c_config,
    );

    // PWM TIM1 CH1 pe PA8 la 1kHz
    let pwm_pin = PwmPin::new(p.PA8, embassy_stm32::gpio::OutputType::PushPull);
    let pwm = SimplePwm::new(
        p.TIM1,
        Some(pwm_pin),
        None, None, None,
        Hertz(1_000),
        Default::default(),
    );

    let btn1 = Input::new(p.PC6, Pull::Up);
    let btn2 = Input::new(p.PC7, Pull::Up);

    spawner.spawn(bluetooth_task(uart)).unwrap();
    for addr in 0x00u8..=0x7F {
        let mut buf = [0u8; 1];
        if i2c.blocking_read(addr, &mut buf).is_ok() {
            info!("I2C device gasit la adresa: 0x{:02X}", addr);
        }
    }
    spawner.spawn(display_task(i2c)).unwrap();
    spawner.spawn(alarm_task(pwm, btn1, btn2)).unwrap();

    info!("Toate task-urile pornite.");
    loop {
        Timer::after(Duration::from_secs(10)).await;
    }
}
