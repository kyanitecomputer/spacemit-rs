//! Link-only fixture. Does not signal ready or claim physical bring-up.
#![no_std]
#![no_main]

use spacemit_rt::TrapFrame;

#[used]
#[unsafe(no_mangle)]
static mut SMOKE_DATA: [u8; 5] = [1, 2, 3, 4, 5];
#[used]
#[unsafe(no_mangle)]
static mut SMOKE_BSS: [u8; 7] = [0; 7];

#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_initialize(_hart: usize) {
    // Retain non-word-sized data/BSS bounds in the linked artifact.
    unsafe {
        let value = core::ptr::read_volatile((&raw const SMOKE_DATA).cast::<u8>());
        core::ptr::write_volatile((&raw mut SMOKE_BSS).cast::<u8>(), value);
    }
    // Deliberately no hardware initialization: this fixture must never signal ready.
}

#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_main(_hart: usize) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_trap(_kind: usize, _frame: &mut TrapFrame) {
    // Fail closed rather than retry an unhandled fault or unacknowledged IRQ.
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
