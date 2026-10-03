#![no_std]
#![no_main]

use core::{
    cell::RefCell,
    sync::atomic::{AtomicU8, AtomicU32, Ordering},
};
use critical_section::Mutex;
use embassy_spacemit::{
    Mailbox, Peripherals, Uart, controllers::InterruptController, executor::Executor,
    notification::Channel, timer,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
#[cfg(not(feature = "k1-rcpu"))]
use spacemit_firmware::io::publication_barrier;
use spacemit_firmware::{Echo, contract::Contract, io::NoncacheableIo};
use spacemit_ipc::Error;
use spacemit_rt::TrapFrame;
use static_cell::StaticCell;
use zerocopy::FromBytes;

#[cfg(feature = "k1-rcpu")]
const IMAGE: u64 = 1;
#[cfg(feature = "k3-rcpu1")]
const IMAGE: u64 = 2;
#[cfg(feature = "k3-rcpu0-experimental")]
const IMAGE: u64 = 3;

// No supplied source proves a physical mapping/cache/host contract. Zero is
// invalid, retained and read volatile so actual setup/service code stays linked.
#[used]
#[unsafe(no_mangle)]
static mut BOARD_CONTRACT: Contract = Contract::ABSENT;
#[cfg(feature = "k1-rcpu")]
spacemit_ipc::resource_table!(pub RESOURCES, spacemit_ipc::wire::Variant::K1);
#[cfg(not(feature = "k1-rcpu"))]
spacemit_ipc::resource_table!(pub RESOURCES, spacemit_ipc::wire::Variant::K3);

// SAFETY: this binary is an independent single-hart image. Runtime parks all
// other harts; only this hart and its masked, non-nested ISR access the mailbox.
// This wrapper never escapes this module or migrates between cores.
struct LocalMailbox(Mailbox);
unsafe impl Send for LocalMailbox {}
impl core::ops::Deref for LocalMailbox {
    type Target = Mailbox;
    fn deref(&self) -> &Mailbox {
        &self.0
    }
}
impl core::ops::DerefMut for LocalMailbox {
    fn deref_mut(&mut self) -> &mut Mailbox {
        &mut self.0
    }
}
static MAILBOX: Mutex<RefCell<Option<LocalMailbox>>> = Mutex::new(RefCell::new(None));
static CONTROLLER: Mutex<RefCell<Option<InterruptController>>> = Mutex::new(RefCell::new(None));
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static DEFERRED: AtomicU8 = AtomicU8::new(0);
static KICKS: AtomicU8 = AtomicU8::new(0);
static IRQ: AtomicU32 = AtomicU32::new(0);
static IDS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
static EXECUTOR: StaticCell<Executor> = StaticCell::new();
static ECHO: StaticCell<Echo> = StaticCell::new();

struct LocalCriticalSection;
critical_section::set_impl!(LocalCriticalSection);
unsafe impl critical_section::Impl for LocalCriticalSection {
    unsafe fn acquire() -> usize {
        let old: usize;
        unsafe {
            core::arch::asm!("csrrci {old}, mstatus, 8", old = out(reg) old, options(nostack));
        }
        old & 8
    }
    unsafe fn release(state: usize) {
        if state != 0 {
            unsafe {
                core::arch::asm!("csrsi mstatus, 8", options(nostack));
            }
        }
    }
}
fn halt() -> ! {
    loop {
        core::hint::spin_loop();
    }
}
fn channel(index: usize) -> Channel {
    Channel::new(index as u8).unwrap_or_else(|| halt())
}
fn kick(id: u32) {
    let bit = if id == IDS[0].load(Ordering::Relaxed) {
        1
    } else if id == IDS[1].load(Ordering::Relaxed) {
        2
    } else {
        halt()
    };
    KICKS.fetch_or(bit, Ordering::Release);
}
fn service_mailbox() {
    critical_section::with(|cs| {
        let mut slot = MAILBOX.borrow(cs).borrow_mut();
        let mailbox = slot.as_mut().unwrap_or_else(|| halt());
        #[cfg(not(feature = "k1-rcpu"))]
        for i in 0..4 {
            let bit = 1 << i;
            if DEFERRED.load(Ordering::Acquire) & bit != 0
                && mailbox.service_deferred(channel(i), |_| WAKE.signal(()))
            {
                DEFERRED.fetch_and(!bit, Ordering::AcqRel);
            }
        }
        for i in 0..2 {
            let bit = 1 << i;
            #[cfg(feature = "k1-rcpu")]
            let ch = channel(i);
            #[cfg(not(feature = "k1-rcpu"))]
            let ch = channel(i + 1);
            if KICKS.load(Ordering::Acquire) & bit != 0 && mailbox.try_notify(ch).is_ok() {
                KICKS.fetch_and(!bit, Ordering::AcqRel);
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_initialize(hart: usize) {
    let mut bytes = [0u8; core::mem::size_of::<Contract>()];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = unsafe {
            (&raw const BOARD_CONTRACT)
                .cast::<u8>()
                .add(i)
                .read_volatile()
        };
    }
    let contract = Contract::read_from_bytes(&bytes).unwrap_or_else(|_| halt());
    unsafe extern "C" {
        static _start: u8;
    }
    let entry = (&raw const _start) as usize as u64;
    // Shipped images stop HERE, before peripheral MMIO, queue setup or ready.
    contract
        .validate_physical(IMAGE, hart as u64, entry)
        .unwrap_or_else(|_| halt());
    if contract
        .notify_ids
        .iter()
        .any(|id| id.get() > u32::MAX as u64)
    {
        halt();
    }
    verify_dtb(contract);
    IRQ.store(contract.mailbox_irq.get() as u32, Ordering::Relaxed);
    for (slot, id) in IDS.iter().zip(contract.notify_ids) {
        slot.store(id.get() as u32, Ordering::Relaxed);
    }
    let p = unsafe { Peripherals::take() }.unwrap_or_else(|| halt());
    timer::init(p.timer).unwrap_or_else(|_| halt());
    let mut controller = InterruptController::init(p.interrupts).unwrap_or_else(|_| halt());
    #[cfg(feature = "k1-rcpu")]
    let mailbox = {
        controller.enable_timer().unwrap_or_else(|_| halt());
        controller
            .enable_level(contract.mailbox_irq.get() as u16, 1)
            .unwrap_or_else(|_| halt());
        Mailbox::new(p.mailbox)
    };
    #[cfg(not(feature = "k1-rcpu"))]
    let mailbox = {
        controller
            .enable(contract.mailbox_irq.get() as u32, 1)
            .unwrap_or_else(|_| halt());
        let mut mailbox = Mailbox::new(p.mailbox3, contract.mailbox_user.get() == 0);
        mailbox.enable_receive(channel(1));
        mailbox.enable_receive(channel(2));
        if IMAGE == 3 {
            mailbox.enable_receive(channel(0));
        }
        mailbox
    };
    critical_section::with(|cs| {
        *MAILBOX.borrow(cs).borrow_mut() = Some(LocalMailbox(mailbox));
        *CONTROLLER.borrow(cs).borrow_mut() = Some(controller);
        let mut uart = Uart::inherited(p.uart0);
        for byte in b"Rust auxiliary software lab; PM unsupported\r\n" {
            uart.write_byte(*byte, 10000).unwrap_or_else(|_| halt());
        }
    });
    #[cfg(not(feature = "k1-rcpu"))]
    unsafe {
        core::arch::asm!("csrs mie, {bits}", bits = in(reg) (1usize << 7 | 1 << 11), options(nostack));
    }
    // Core0 deliberately NEVER signals management-ready, even with Base active.
    #[cfg(feature = "k3-rcpu1")]
    {
        use spacemit_rt::boot::{BootIo, ReadyPrerequisites, Target, signal_ready};
        struct Ready;
        impl BootIo for Ready {
            fn read_ready_flag(&mut self, address: u64) -> u32 {
                if address != 0xc088007c {
                    halt();
                }
                unsafe {
                    spacemit_pac::k3_boot::Boot::from_ptr(spacemit_pac::chip::BOOT_BASE as *mut ())
                }
                .core0_boot_entry_lo()
                .read()
            }
            fn publish_barrier(&mut self) {
                publication_barrier();
            }
            fn write_ready_flag(&mut self, address: u64, value: u32) {
                if address != 0xc088007c {
                    halt();
                }
                unsafe {
                    spacemit_pac::k3_boot::Boot::from_ptr(spacemit_pac::chip::BOOT_BASE as *mut ())
                }
                .core0_boot_entry_lo()
                .write_value(value);
            }
        }
        signal_ready(
            Target::Rt24Core1,
            hart as u32,
            ReadyPrerequisites {
                board_configuration_validated: true,
                shared_memory_and_cache_policy_validated: true,
                interrupt_and_mailbox_configuration_ready: true,
                host_pm_paths_disabled: true,
                rpmi_disabled_in_board_configuration: true,
            },
            &mut Ready,
        )
        .unwrap_or_else(|_| halt());
    }
}
fn verify_dtb(contract: Contract) {
    use sha2::{Digest, Sha256};
    let len = usize::try_from(contract.dtb.len.get()).unwrap_or_else(|_| halt());
    let address = usize::try_from(contract.dtb.remote.get()).unwrap_or_else(|_| halt());
    if len > 1024 * 1024 || address.checked_add(len).is_none() {
        halt();
    }
    let mut hash = Sha256::new();
    let mut header = [0; 8];
    for i in 0..len {
        let byte = unsafe { (address as *const u8).add(i).read_volatile() };
        if let Some(slot) = header.get_mut(i) {
            *slot = byte;
        }
        hash.update([byte]);
    }
    if header[..4] != [0xd0, 0x0d, 0xfe, 0xed]
        || u32::from_be_bytes(header[4..8].try_into().unwrap()) as usize != len
        || hash.finalize().as_slice() != contract.dtb_sha256
    {
        halt();
    }
}

#[embassy_executor::task]
async fn queues(contract: Contract) {
    let config = contract
        .validate_physical(IMAGE, contract.hart.get(), contract.entry.get())
        .unwrap_or_else(|_| halt());
    let regions = [
        config.resource,
        config.rings[0],
        config.rings[1],
        config.buffers,
    ];
    let mut io = unsafe { NoncacheableIo::new(regions, kick) };
    #[cfg(feature = "k3-rcpu0-experimental")]
    let (mut rpm_transport, mut rpm_server) = {
        use spacemit_firmware::{LAB_IDENTITY, UnsupportedPlatform, io::NoncacheableCache};
        use spacemit_rpmi::{
            Server,
            transport::{Layout, MappedMemory, Transport},
        };
        let memory = unsafe {
            MappedMemory::new(
                contract.rpmi.remote.get() as *mut u8,
                16384,
                NoncacheableCache::new(),
            )
        }
        .unwrap_or_else(|_| halt());
        let mut transport = Transport::new(memory, Layout::new(256, 4096, 4096, 16384).unwrap())
            .unwrap_or_else(|_| halt());
        // Only under the proof flag for a stopped peer. Never reset live queues.
        transport.initialize().unwrap_or_else(|_| halt());
        (
            transport,
            Server::<_, 256>::new(LAB_IDENTITY, UnsupportedPlatform).unwrap(),
        )
    };
    let mut echo = None;
    loop {
        service_mailbox();
        if echo.is_none() {
            match Echo::new(config, &mut io) {
                Ok(value) => echo = Some(ECHO.init(value)),
                Err(Error::NotReady) => {}
                Err(_) => halt(),
            }
        }
        if let Some(echo) = echo.as_mut() {
            echo.poll(&mut io).unwrap_or_else(|_| halt());
        }
        #[cfg(feature = "k3-rcpu0-experimental")]
        {
            let report = rpm_server
                .poll(&mut rpm_transport, 13)
                .unwrap_or_else(|_| halt());
            if report.acknowledged != 0 {
                publication_barrier();
                critical_section::with(|cs| {
                    let _ = MAILBOX
                        .borrow(cs)
                        .borrow_mut()
                        .as_mut()
                        .unwrap()
                        .try_notify(channel(0));
                });
                // Host RPMI polls ACKs, no MSI is advertised. A lost/full kick
                // does not replay an operation or claim physical MSI delivery.
            }
        }
        embassy_futures::select::select(WAKE.wait(), embassy_time::Timer::after_millis(1)).await;
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_main(_hart: usize) -> ! {
    let mut bytes = [0; core::mem::size_of::<Contract>()];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = unsafe {
            (&raw const BOARD_CONTRACT)
                .cast::<u8>()
                .add(i)
                .read_volatile()
        };
    }
    let contract = Contract::read_from_bytes(&bytes).unwrap_or_else(|_| halt());
    let executor = EXECUTOR.init(Executor::take().unwrap_or_else(|| halt()));
    unsafe {
        core::arch::asm!("csrsi mstatus, 8", options(nostack));
    }
    executor.run(|spawner| {
        spawner.spawn(queues(contract).unwrap());
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn spacemit_rt_trap(_kind: usize, frame: &mut TrapFrame) {
    #[cfg(feature = "k1-rcpu")]
    let cause = spacemit_firmware::trap::n308_interrupt_code(frame.mcause as u32);
    #[cfg(not(feature = "k1-rcpu"))]
    let cause = spacemit_firmware::trap::rt24_interrupt_code(frame.mcause);
    let Some(cause) = cause else {
        halt();
    };
    if cause == 7 {
        timer::on_interrupt();
        return;
    }
    fn mailbox_irq() {
        critical_section::with(|cs| {
            let report = MAILBOX
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .unwrap_or_else(|| halt())
                .on_interrupt(|_| WAKE.signal(()));
            DEFERRED.fetch_or(report.deferred, Ordering::Release);
        });
    }
    #[cfg(feature = "k1-rcpu")]
    if cause == IRQ.load(Ordering::Relaxed) as usize {
        mailbox_irq();
        return;
    }
    #[cfg(not(feature = "k1-rcpu"))]
    if cause == 11 {
        critical_section::with(|cs| {
            CONTROLLER
                .borrow(cs)
                .borrow_mut()
                .as_mut()
                .unwrap_or_else(|| halt())
                .on_external_interrupt(32, |source| {
                    if source == IRQ.load(Ordering::Relaxed) {
                        mailbox_irq();
                        true
                    } else {
                        false
                    }
                });
        });
        return;
    }
    halt();
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    halt()
}
