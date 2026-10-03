//! ELF-section/link check only, NOT a bootable board image.
#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

spacemit_ipc::resource_table!(pub RESOURCES, spacemit_ipc::wire::Variant::K3);

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(target_os = "none"))]
fn main() {
    assert_eq!(core::ptr::addr_of_mut!(RESOURCES) as usize % 256, 0);
}
