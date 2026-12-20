#![no_std]
#![no_main]
#![allow(dead_code, unused_variables, unused_imports, unused_mut)]

extern crate alloc;

mod block;
mod bootinfo;
mod console;
mod cpu;
mod exit;
mod fs;
mod heap;
mod input;
mod memory;
mod pmm;
mod pci;
mod device;
#[cfg(feature = "usb")]
mod usb;
#[cfg(feature = "audio")]
mod audio;
#[cfg(feature = "audio")]
mod audio_driver;
mod power;
mod sleep;
mod hotplug;
mod devicetree;
mod process;
mod service;
mod security;
mod net;
mod serial;
mod storage;
mod sysinfo;
mod vmm;
#[cfg(feature = "bare")]
mod threads;
mod user;
mod virtio;
#[cfg(feature = "packages")]
mod packages;
#[cfg(feature = "init")]
mod init;
#[cfg(feature = "embedded")]
mod embedded;
#[cfg(feature = "graphics")]
mod graphics;
#[cfg(feature = "graphics")]
mod font;
#[cfg(feature = "alloc")]
extern crate alloc;

use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::entry_point;
use bootloader_api::info::{BootInfo, MemoryRegionKind};

use cpu::TIMER_FREQUENCY;
use heap::HEAP_MAPPED_PAGES;
use vmm::mapper::Mapper;

/// Base address of the physical-memory direct map.
///
/// The kernel asks the bootloader for a direct map of physical memory. Without
/// it the kernel cannot dereference its own page tables, so the virtual-memory
/// subsystem and the heap could not work.
pub const PHYSICAL_MEMORY_OFFSET: u64 = 0xFFFF_8000_0000_0000;

/// Number of timer ticks the kernel waits for before it reports success.
const TIMER_TICKS_TARGET: u64 = 5;

/// Upper bound of the spin loop that waits for the timer ticks.
///
/// The bound only matters when the timer does not work at all: the loop gives
/// up instead of hanging the machine.
const TIMER_WAIT_SPINS: u64 = 400_000_000;

/// Configuration handed to the bootloader through the `.bootloader-config`
/// section of the kernel image.
pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::FixedAddress(PHYSICAL_MEMORY_OFFSET));
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

/// The global allocator of the kernel.
///
/// The kernel heap is the only allocator the kernel has, so every allocation
/// the Rust runtime performs goes through it.
#[global_allocator]
static GLOBAL_ALLOCATOR: heap::KernelGlobalAlloc = heap::KernelGlobalAlloc;

/// Elvaris kernel entry point.
///
/// The `bootloader` crate jumps here after setting up paging, a kernel stack,
/// and a fresh page table. Interrupts are disabled. The only safe thing to do
/// at this stage is read `BootInfo` and emit a diagnostic message.
fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    // SAFETY: this is the first code the kernel runs after the bootloader
    // hands off control. COM1 is already programmed by the bootloader.
    unsafe { serial::init() };

    unsafe {
        serial::write_str("Elvaris kernel: started on x86-64\r\n");
        serial::write_str("Elvaris kernel: boot information received\r\n");

        // Count usable memory regions so we can prove the boot information
        // arrived.
        let usable_count = boot_info
            .memory_regions
            .iter()
            .filter(|r| r.kind == MemoryRegionKind::Usable)
            .count();

        let mut buf = [0u8; 64];
        let msg = serial::format_usize(
            &mut buf,
            b"Elvaris kernel: usable memory regions: ",
            usable_count,
        );
        serial::write_bytes(msg);
        serial::write_newline();
    }

    // Inspect and report the full BootInfo inventory.
    bootinfo::report(boot_info);

    // Validate and report the memory map.
    let regions: &[bootloader_api::info::MemoryRegion] = boot_info.memory_regions.as_ref();
    // SAFETY: the bootloader guarantees the memory_regions slice is valid for
    // the lifetime of BootInfo, which is 'static mut at entry.
    let summary = unsafe { memory::validate_and_summarize(regions) };
    memory::report_summary(&summary);

    // Physical memory management initialization.
    if !pmm::init_from_memory_map(regions) {
        panic!("pmm: initialization failed");
    }
    // The kernel keeps the numbers of the physical memory: the shell asks
    // the kernel for them long after the boot sequence is over.
    pmm::with_allocator(|allocator| {
        sysinfo::record_frames(
            allocator.total_frames(),
            allocator.allocated_frames(),
            allocator.free_frames(),
        );
        unsafe {
            serial::write_str("Elvaris kernel: pmm: usable_regions=");
            serial::write_fmt(core::format_args!("{}", allocator.usable_region_count()));
            serial::write_str(" total_frames=");
            serial::write_fmt(core::format_args!("{}", allocator.total_frames()));
            serial::write_str(" allocated_frames=");
            serial::write_fmt(core::format_args!("{}", allocator.allocated_frames()));
            serial::write_newline();
        }
    });

    // The physical-memory direct map is what makes the page tables reachable.
    let phys_offset = boot_info.physical_memory_offset.as_ref().copied();
    if phys_offset.is_none() {
        panic!("vmm: the bootloader did not provide a physical memory mapping");
    }

    // The registers of the local APIC live in a page outside the usable
    // physical memory, so the bootloader does not map them. The kernel maps
    // the page itself before it touches the local APIC.
    with_mapper(phys_offset, |mapper| {
        if let Err(err) = mapper.map_page_to(
            cpu::apic::LAPIC_VIRTUAL_BASE,
            cpu::apic::LAPIC_PHYSICAL_BASE,
            cpu::MMIO_PAGE_FLAGS,
        ) {
            panic!("cpu: could not map the local apic registers: {:?}", err);
        }
    });
    cpu::apic::set_base(cpu::apic::LAPIC_VIRTUAL_BASE);
    unsafe {
        serial::write_str("Elvaris kernel: cpu: apic registers mapped at 0x");
        serial::write_fmt(core::format_args!("{:x}", cpu::apic::LAPIC_VIRTUAL_BASE));
        serial::write_newline();
    }

    // Report the state the bootloader left the processor in. The report is
    // taken before the kernel installs its own tables, so it shows the
    // bootloader's global and interrupt descriptor tables.
    cpu::state::report();

    // Kernel heap: map the initial heap pages and hand them to the allocator.
    let frames_used = with_mapper(phys_offset, |mapper| {
        if let Err(err) = heap::init(mapper) {
            panic!("heap: initialization failed: {:?}", err);
        }
        mapper.take_allocated_frames()
    });
    unsafe {
        serial::write_str("Elvaris kernel: heap: init ok\r\n");
    }

    // The heap must have taken its pages from the PMM: the frame count has to
    // grow by at least the number of heap pages, and by no more than that
    // plus the page-table frames the mapping needed plus the frame the
    // mapper refuses to map (physical address zero).
    if frames_used < HEAP_MAPPED_PAGES as u64 || frames_used > HEAP_MAPPED_PAGES as u64 + 32 {
        panic!("heap: unexpected pmm frame usage: {}", frames_used);
    }
    unsafe {
        serial::write_str("Elvaris kernel: heap: pmm_frames=");
        serial::write_fmt(core::format_args!("{}", frames_used));
        serial::write_str(" ok\r\n");
    }

    // Exercise process page-table ownership against the live PMM/VMM state.
    // This verifies the memory groundwork, not independent process execution.
    let allocator_frames_before = pmm::with_allocator(|allocator| allocator.allocated_frames());
    let kernel_root = with_mapper(phys_offset, |mapper| mapper.pml4_address());
    let physical_offset = phys_offset.unwrap();
    let mut first_address_space =
        match process::process::AddressSpace::create(physical_offset) {
            Ok(address_space) => address_space,
            Err(err) => panic!("process: address-space self-test failed: {:?}", err),
        };
    let mut second_address_space =
        match process::process::AddressSpace::create(physical_offset) {
            Ok(address_space) => address_space,
            Err(err) => {
                if first_address_space.cleanup(physical_offset) > 0 {
                    panic!("process: first address-space cleanup failed");
                }
                panic!("process: second address-space self-test failed: {:?}", err);
            }
        };
    if first_address_space.pml4_phys == kernel_root
        || second_address_space.pml4_phys == kernel_root
        || first_address_space.owned_frames_count == 0
        || second_address_space.owned_frames_count == 0
    {
        panic!("process: address-space self-test did not create owned roots");
    }
    let first_data_frame = vmm::translate::translate(
        first_address_space.pml4_phys,
        physical_offset,
        user::address::USER_DATA_BASE,
    )
    .map(|(frame, _)| frame)
    .unwrap_or_else(|| panic!("process: first user data page is not mapped"));
    let second_data_frame = vmm::translate::translate(
        second_address_space.pml4_phys,
        physical_offset,
        user::address::USER_DATA_BASE,
    )
    .map(|(frame, _)| frame)
    .unwrap_or_else(|| panic!("process: second user data page is not mapped"));
    if first_data_frame == second_data_frame {
        panic!("process: user data pages are shared between address spaces");
    }
    // SAFETY: the bootloader's direct map keeps the allocated frame
    // accessible independently of which user root is active.
    let first_data_byte =
        unsafe { core::ptr::read_volatile(physical_offset.wrapping_add(first_data_frame) as *const u8) };
    if first_data_byte != 0 {
        panic!("process: a newly allocated user page was not zeroed");
    }
    if vmm::translate::translate(
        first_address_space.pml4_phys,
        physical_offset,
        heap::HEAP_VIRT_BASE,
    )
    .is_none()
        || vmm::translate::translate(
            second_address_space.pml4_phys,
            physical_offset,
            heap::HEAP_VIRT_BASE,
        )
        .is_none()
    {
        panic!("process: kernel heap mapping was not retained");
    }
    let first_cleanup_failures = first_address_space.cleanup(physical_offset);
    let second_cleanup_failures = second_address_space.cleanup(physical_offset);
    if first_cleanup_failures > 0 || second_cleanup_failures > 0 {
        panic!("process: address-space self-test cleanup failed");
    }
    let allocator_frames_after = pmm::with_allocator(|allocator| allocator.allocated_frames());
    if allocator_frames_after != allocator_frames_before {
        panic!(
            "process: address-space cleanup changed PMM baseline: before={} after={}",
            allocator_frames_before, allocator_frames_after
        );
    }
    unsafe {
        serial::write_str(
            "Elvaris kernel: process: private address spaces isolated; PMM baseline restored\r\n",
        );
    }

    // Exercise the heap: allocate, write, verify, free, exhaust.
    if let Err(err) = heap::self_test() {
        panic!("heap: self test failed: {:?}", err);
    }
    unsafe {
        serial::write_str("Elvaris kernel: heap: self_test ok\r\n");
    }
    heap::report();

    // Initialize security subsystem
    security::init();
    unsafe {
        serial::write_str("Elvaris kernel: security: initialized\r\n");
    }

    // Initialize package subsystem
    #[cfg(feature = "packages")]
    {
        packages::init();
        unsafe {
            serial::write_str("Elvaris kernel: packages: initialized\r\n");
        }
    }

    // Initialize the device manager and discover PCI hardware. Devices are
    // registered as Discovered; drivers bind to them in later phases. Discovery
    // failure does not prevent boot.
    device::init();
    let discovered = device::discover_pci();
    unsafe {
        serial::write_fmt(core::format_args!(
            "Elvaris kernel: device: discovered {} pci devices\r\n",
            discovered
        ));
    }
    device::report();

    // Embedded profile: initialize state/embedded subsystems if enabled
    #[cfg(feature = "embedded")]
    {
        unsafe { serial::write_str("Elvaris kernel: embedded: profile enabled\r\n"); }
    }

    // Initialize the input subsystem (Phase 19.2). Physical-style keyboard and
    // mouse devices are registered as DeviceClass::Input and routed through
    // the shared input-event abstraction.
    input::device::init();
    unsafe {
        serial::write_str("Elvaris kernel: input: initialized\r\n");
    }

    #[cfg(feature = "usb")]
    {
        // Discover USB host controllers on the PCI bus (class 0x0C, subclass 0x03)
        // and register them with the USB subsystem. USB enumeration happens as
        // devices attach.
        usb::discover_host_controllers();
        usb::report();
    }

    #[cfg(feature = "audio")]
    {
        // Initialize the audio subsystem (Phase 19.4). Audio mixing runs through
        // the audio service; applications do not access audio hardware directly.
        audio::init();
        unsafe {
            serial::write_str("Elvaris kernel: audio: initialized\r\n");
        }

        // Discover physical audio devices (Phase 19.5). A driver is bound when a
        // device is attached; discovery itself never prevents boot.
        let found = audio_driver::discover_audio_devices();
        unsafe {
            serial::write_fmt(core::format_args!(
                "Elvaris kernel: audio: {} device(s) discovered\r\n",
                found
            ));
        }
    }

    // Initialize the power subsystem (Phase 19.6). Power and battery
    // information is exposed read-only; no power state is changed yet.
    power::init();
    unsafe {
        serial::write_str("Elvaris kernel: power: initialized\r\n");
    }

    // Initialize the sleep/resume foundation (Phase 19.7). Suspend requires
    // device ownership and power information to be stable first.
    sleep::init();
    hotplug::init();
    unsafe {
        serial::write_str("Elvaris kernel: sleep: initialized\r\n");
    }

    #[cfg(feature = "graphics")]
    {
        // Initialize graphics subsystem (Phase 18.1). Failure falls back to
        // serial mode; it never prevents boot.
        match graphics::init(boot_info) {
            Ok(()) => unsafe {
                serial::write_str("Elvaris kernel: graphics: initialized\r\n");
            },
            Err(err) => unsafe {
                serial::write_str("graphics: initialization failed: ");
                serial::write_fmt(core::format_args!("{:?}", err));
                serial::write_str("\r\n");
                serial::write_str("graphics: falling back to serial mode\r\n");
            },
        }
    }

    // Initialize networking
    net::service::init_network();
    unsafe {
        serial::write_str("Elvaris kernel: --- end heap ---\r\n");
    }

    // Minimal init and service supervision for embedded profiles
    #[cfg(all(feature = "init", feature = "embedded"))]
    {
        unsafe { serial::write_str("Elvaris kernel: init: starting embedded service supervision\r\n"); }
    }

    // CPU infrastructure: the global descriptor table, the task state segment,
    // the interrupt descriptor table, the interrupt controllers and the timer.
    // The interrupts stay disabled while this runs.
    let kernel_stack_top = boot_info.kernel_stack_bottom + boot_info.kernel_stack_len;
    let cpu_init = cpu::init(kernel_stack_top);
    unsafe {
        serial::write_str("Elvaris kernel: cpu: kernel_stack_top=0x");
        serial::write_fmt(core::format_args!("{:x}", kernel_stack_top));
        serial::write_str(" timer_hz=");
        serial::write_fmt(core::format_args!("{}", TIMER_FREQUENCY));
        serial::write_newline();
    }

    // Every handler is installed: the interrupts can be enabled now.
    cpu::enable_interrupts();
    unsafe {
        serial::write_str("Elvaris kernel: cpu: interrupts enabled\r\n");
    }

    // Wait for the timer and prove that the interrupt path works.
    let ticks = cpu::wait_for_timer_ticks(TIMER_TICKS_TARGET, TIMER_WAIT_SPINS);
    unsafe {
        serial::write_str("Elvaris kernel: interrupts: timer_ticks=");
        serial::write_fmt(core::format_args!("{}", ticks));
        serial::write_str(" hardware_interrupts=");
        serial::write_fmt(core::format_args!("{}", cpu::timer::hardware_interrupts()));
        serial::write_str(" total=");
        serial::write_fmt(core::format_args!("{}", cpu::timer::total_interrupts()));
        serial::write_newline();
    }
    if ticks == 0 {
        panic!("cpu: no timer interrupt was received");
    }
    unsafe {
        serial::write_str("Elvaris kernel: interrupts: timer ok\r\n");
        serial::write_str("Elvaris kernel: cpu: apic_enabled=");
        serial::write_fmt(core::format_args!("{}", cpu_init.apic_enabled));
        serial::write_str(" pit_divisor=");
        match cpu_init.pit_divisor {
            Some(divisor) => serial::write_fmt(core::format_args!("{}", divisor)),
            None => serial::write_str("none"),
        }
        serial::write_newline();
        serial::write_str("Elvaris kernel: --- end interrupts ---\r\n");
    }

    // The filesystem of the machine. It holds the programs of the userland,
    // and it is the only way a user program reaches a file.
    if let Err(err) = with_mapper(phys_offset, storage::initialize) {
        panic!("storage: the filesystem could not be created: {:?}", err);
    }
    unsafe {
        serial::write_str("Elvaris kernel: storage: the filesystem is mounted\r\n");
    }

    // User mode: the kernel creates an address space for one user program,
    // loads a fixed image into it, enters ring 3, and takes the program down
    // again when it ends.
    let user_interrupt_stack = match user::allocate_interrupt_stack() {
        Ok(top) => top,
        Err(err) => panic!("user: could not allocate the interrupt stack: {:?}", err),
    };
    // The processor switches to this stack whenever an event arrives from
    // user mode, so the events of the user program never reach the stack the
    // kernel itself runs on.
    cpu::tss::set_privilege_stack(user_interrupt_stack);
    unsafe {
        serial::write_str("Elvaris kernel: user: interrupt stack=0x");
        serial::write_fmt(core::format_args!("{:x}", user_interrupt_stack));
        serial::write_newline();
    }

    user::report();

    if let Err(err) = with_mapper(phys_offset, user::prepare) {
        panic!("user: could not prepare the user program: {:?}", err);
    }
    let outcome = user::run();

    user::report_outcome(outcome);

    unsafe {
        serial::write_str("Elvaris kernel: user: syscalls=");
        serial::write_fmt(core::format_args!("{}", user::session::last_syscalls()));
        serial::write_newline();
    }

    // The self test of the user-mode subsystem: two probes that do something
    // the kernel has to refuse. The kernel has to survive both of them.
    if let Err(err) = user::self_test() {
        panic!("user: the self test failed: {:?}", err);
    }

    // The userland: the first program of the machine starts the shell, and
    // the shell runs the programs the person at the console asks for.
    let userland = match user::start_userland() {
        Ok(outcome) => outcome,
        Err(err) => panic!("user: the userland could not start: {:?}", err),
    };
    user::report_outcome(userland);

    // Report process table for scheduler validation.
    crate::process::report();

    unsafe {
        serial::write_str("Elvaris kernel: --- end user ---\r\n");

        serial::write_str("Elvaris kernel: pmm: allocated_frames=");
        serial::write_fmt(core::format_args!(
            "{}",
            pmm::with_allocator(|allocator| allocator.allocated_frames())
        ));
        serial::write_str(" free_frames=");
        serial::write_fmt(core::format_args!(
            "{}",
            pmm::with_allocator(|allocator| allocator.free_frames())
        ));
        serial::write_newline();
    }

    // The files of the machine are written back before it stops, so they
    // survive a restart.
    let _ = storage::sync();

    // Signal successful boot to the host via the QEMU debugcon device, then
    // halt. This is development-only; see exit.rs.
    unsafe { serial::flush() };
    unsafe { exit::exit(exit::EXIT_SUCCESS) };

    // Halt. No scheduling, no subsystems yet.
    halt()
}

/// Run one virtual-memory operation with the global physical frame allocator.
fn with_mapper<R>(phys_offset: Option<u64>, f: impl FnOnce(&mut Mapper<'_>) -> R) -> R {
    pmm::with_allocator(|allocator| {
        // SAFETY: CR3 is the kernel address space and the bootloader's direct
        // map is available for every page table this mapper touches.
        let mut mapper = match unsafe { Mapper::new(allocator, phys_offset) } {
            Ok(mapper) => mapper,
            Err(err) => panic!("vmm: mapper creation failed: {:?}", err),
        };
        f(&mut mapper)
    })
}

/// Halt the CPU. With interrupts disabled this is a permanent stop.
fn halt() -> ! {
    loop {
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    unsafe {
        serial::write_str("Elvaris kernel: PANIC\r\n");

        // Print the panic message if one was provided.
        let msg = info.message();
        serial::write_str("Elvaris kernel: message: ");
        serial::write_fmt(core::format_args!("{}", msg));
        serial::write_newline();

        // Print the source location where available.
        if let Some(loc) = info.location() {
            serial::write_str("Elvaris kernel: location: ");
            serial::write_fmt(core::format_args!(
                "{}:{}:{}",
                loc.file(),
                loc.line(),
                loc.column()
            ));
            serial::write_newline();
        } else {
            serial::write_str("Elvaris kernel: location: unknown\r\n");
        }

        // Signal the panic exit code to the host before halting.
        exit::exit(exit::EXIT_PANIC);
    }

    halt()
}
#[cfg(feature = "graphics")]
mod surface;
#[cfg(feature = "graphics")]
mod render;
#[cfg(feature = "graphics")]
mod graphics_input;
#[cfg(feature = "graphics")]
mod compositor;
#[cfg(feature = "graphics")]
mod window;
#[cfg(feature = "graphics")]
mod graphics_session;
#[cfg(feature = "shell")]
mod terminal_emulator;
#[cfg(feature = "desktop")]
mod desktop;
#[cfg(feature = "graphics")]
mod graphics_test;
