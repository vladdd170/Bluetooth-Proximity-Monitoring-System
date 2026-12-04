#![no_std]
#![no_main]

use defmt::info;
use embassy_executor::Spawner;
use embassy_stm32::{
    bind_interrupts,
    peripherals,
    usart::{self, BufferedUart, Config as UartConfig},
};
use embassy_time::{Duration, Timer};
use {defmt_rtt as _, panic_probe as _};

static mut TX_BUF: [u8; 64] = [0u8; 64];
static mut RX_BUF: [u8; 256] = [0u8; 256];

bind_interrupts!(struct Irqs {
    USART1 => usart::BufferedInterruptHandler<peripherals::USART1>;
});

// Emitorul sta conectat si raspunde la ping-urile de la baza.
// HM-10 face asta automat — STM32 nu trebuie sa faca nimic special.
// las un task care monitorizeaza UART-ul pentru debug
#[embassy_executor::task]
async fn uart_monitor_task(mut uart: BufferedUart<'static>) {
    use embedded_io_async::{Read, Write};

    let mut buf = [0u8; 64];
    info!("Emitator: astept mesaje pe UART...");

    // Initializare HM-10 Slave
    Timer::after(Duration::from_millis(500)).await;

    // Afla adresa MAC
    let _ = uart.write_all(b"AT").await; // test ping
    Timer::after(Duration::from_millis(500)).await; // mai mult timp
    let n = match embassy_time::with_timeout(
        Duration::from_millis(1000),
        uart.read(&mut buf),
    ).await {
        Ok(Ok(n)) => n,
        _ => 0,
    };
    if n > 0 {
        info!("Adresa MAC emitator: {=[u8]:a}", &buf[..n]);
    } else {
        info!("Nu am primit raspuns de la HM-10 - verifica conexiunile TX/RX");
    }

    // Seteaza modul Slave
    let _ = uart.write_all(b"AT+ROLE0").await;
    Timer::after(Duration::from_millis(200)).await;
    let _ = uart.write_all(b"AT+RESET").await;
    Timer::after(Duration::from_millis(500)).await;

    info!("HM-10 initializat ca Slave.");

    loop {
        let n = match embassy_time::with_timeout(
            Duration::from_millis(500),
            uart.read(&mut buf),
        ).await {
            Ok(Ok(n)) => n,
            _ => 0,
        };

        if n > 0 {
            if let Ok(msg) = core::str::from_utf8(&buf[..n]) {
                info!("UART primit: {}", msg);
            }
        }

        Timer::after(Duration::from_millis(100)).await;
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = embassy_stm32::init(Default::default());
    info!("Emitator pornit!");

    // UART1: RX=PA10, TX=PA9 — aceleasi porturi ca baza
    let mut uart_config = UartConfig::default();
    uart_config.baudrate = 9600;
    let uart = unsafe {
        BufferedUart::new(
            p.USART1,
            p.PA10,      // RX - HM-10 TXD
            p.PA9,       // TX - HM-10 RXD
            &mut TX_BUF,
            &mut RX_BUF,
            Irqs,
            uart_config,
        )
        .unwrap()
    };

    spawner.spawn(uart_monitor_task(uart)).unwrap();

    info!("Emitator gata — HM-10 activ pe PA9/PA10.");
    loop {
        Timer::after(Duration::from_secs(10)).await;
    }
}
