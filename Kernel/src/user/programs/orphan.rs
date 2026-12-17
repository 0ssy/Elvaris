//! User programs used to exercise the handling of orphaned children in QEMU.
//!
//! `/bin/orphan-parent` starts `/bin/orphan-child` and ends at once, without
//! waiting for it. The child is an orphan: the kernel reparents it to init,
//! which reaps it when it ends. `/bin/orphan-child` prints one line and ends
//! with the status 7.

use core::arch::global_asm;

global_asm!(
    ".section .user_orphan_parent_text,\"ax\"\n",
    ".globl elvaris_orphan_parent_program\n",
    "elvaris_orphan_parent_program:\n",
    // spawn("/bin/orphan-child", "")
    "    mov eax, 19\n",
    "    lea rdi, [rip + .Lorphan_child_path]\n",
    "    lea rsi, [rip + .Lorphan_child_path_end]\n",
    "    sub rsi, rdi\n",
    "    lea rdx, [rip + .Lorphan_empty]\n",
    "    xor ecx, ecx\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    js .Lorphan_parent_failed\n",
    // The parent ends without waiting: the child is orphaned.
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lorphan_parent_message]\n",
    "    lea rdx, [rip + .Lorphan_parent_message_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov eax, 2\n",
    "    xor edi, edi\n",
    "    int 0x80\n",
    ".Lorphan_parent_failed:\n",
    "    mov eax, 2\n",
    "    mov edi, 99\n",
    "    int 0x80\n",
    "    ud2\n",
    ".Lorphan_child_path:\n",
    "    .ascii \"/bin/orphan-child\"\n",
    ".Lorphan_child_path_end:\n",
    ".Lorphan_empty:\n",
    ".Lorphan_parent_message:\n",
    "    .ascii \"orphan: parent ended without waiting\\n\"\n",
    ".Lorphan_parent_message_end:\n",
    ".globl elvaris_orphan_parent_text_end\n",
    "elvaris_orphan_parent_text_end:\n",
    ".section .user_orphan_child_text,\"ax\"\n",
    ".globl elvaris_orphan_child_program\n",
    "elvaris_orphan_child_program:\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lorphan_child_started]\n",
    "    lea rdx, [rip + .Lorphan_child_started_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov ecx, 500000000\n",
    ".Lorphan_child_work:\n",
    "    dec ecx\n",
    "    jnz .Lorphan_child_work\n",
    "    mov eax, 2\n",
    "    mov edi, 7\n",
    "    int 0x80\n",
    "    ud2\n",
    ".Lorphan_child_started:\n",
    "    .ascii \"orphan: child running\\n\"\n",
    ".Lorphan_child_started_end:\n",
    ".globl elvaris_orphan_child_text_end\n",
    "elvaris_orphan_child_text_end:\n",
);

unsafe extern "C" {
    static elvaris_orphan_parent_program: u8;
    static elvaris_orphan_parent_text_end: u8;
    static elvaris_orphan_child_program: u8;
    static elvaris_orphan_child_text_end: u8;
}

/// The payload of `/bin/orphan-parent`.
pub fn parent_payload() -> &'static [u8] {
    // SAFETY: the symbols are defined by the assembly above.
    unsafe {
        let start = core::ptr::addr_of!(elvaris_orphan_parent_program) as usize;
        let end = core::ptr::addr_of!(elvaris_orphan_parent_text_end) as usize;
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}

/// The payload of `/bin/orphan-child`.
pub fn child_payload() -> &'static [u8] {
    // SAFETY: the symbols are defined by the assembly above.
    unsafe {
        let start = core::ptr::addr_of!(elvaris_orphan_child_program) as usize;
        let end = core::ptr::addr_of!(elvaris_orphan_child_text_end) as usize;
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}
