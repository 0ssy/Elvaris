//! User programs used to exercise concurrent scheduler execution in QEMU.

use core::arch::global_asm;

global_asm!(
    ".section .user_scheduler_parent_text,\"ax\"\n",
    ".globl elvaris_scheduler_parent_program\n",
    "elvaris_scheduler_parent_program:\n",
    // spawn("/bin/scheduler-child", "")
    "    mov eax, 19\n",
    "    lea rdi, [rip + .Lscheduler_child_path]\n",
    "    lea rsi, [rip + .Lscheduler_child_path_end]\n",
    "    sub rsi, rdi\n",
    "    lea rdx, [rip + .Lscheduler_empty]\n",
    "    xor ecx, ecx\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    js .Lscheduler_parent_failed\n",
    "    mov r12, rax\n",
    // Allow timer preemption while both parent and child are runnable.
    "    mov ecx, 20000000\n",
    ".Lscheduler_parent_work:\n",
    "    dec ecx\n",
    "    jnz .Lscheduler_parent_work\n",
    // wait(child_pid)
    "    mov eax, 14\n",
    "    mov rdi, r12\n",
    "    int 0x80\n",
    "    cmp rax, 42\n",
    "    jne .Lscheduler_parent_failed\n",
    // A reaped child must not produce a second successful wait result.
    "    mov eax, 14\n",
    "    mov rdi, r12\n",
    "    int 0x80\n",
    "    cmp rax, -1\n",
    "    jne .Lscheduler_parent_failed\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_wait_ok]\n",
    "    lea rdx, [rip + .Lscheduler_wait_ok_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_reap_ok]\n",
    "    lea rdx, [rip + .Lscheduler_reap_ok_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov eax, 2\n",
    "    xor edi, edi\n",
    "    int 0x80\n",
    ".Lscheduler_parent_failed:\n",
    "    mov eax, 2\n",
    "    mov edi, 99\n",
    "    int 0x80\n",
    "    ud2\n",
    ".Lscheduler_child_path:\n",
    "    .ascii \"/bin/scheduler-child\"\n",
    ".Lscheduler_child_path_end:\n",
    ".Lscheduler_empty:\n",
    ".Lscheduler_wait_ok:\n",
    "    .ascii \"scheduler: wait returned status=42\\n\"\n",
    ".Lscheduler_wait_ok_end:\n",
    ".Lscheduler_reap_ok:\n",
    "    .ascii \"scheduler: second wait rejected\\n\"\n",
    ".Lscheduler_reap_ok_end:\n",
    ".globl elvaris_scheduler_parent_text_end\n",
    "elvaris_scheduler_parent_text_end:\n",
    ".section .user_scheduler_child_text,\"ax\"\n",
    ".globl elvaris_scheduler_child_program\n",
    "elvaris_scheduler_child_program:\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_child_started]\n",
    "    lea rdx, [rip + .Lscheduler_child_started_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov ecx, 500000000\n",
    ".Lscheduler_child_work:\n",
    "    dec ecx\n",
    "    jnz .Lscheduler_child_work\n",
    "    mov eax, 2\n",
    "    mov edi, 42\n",
    "    int 0x80\n",
    "    ud2\n",
    ".Lscheduler_child_started:\n",
    "    .ascii \"scheduler: child running\\n\"\n",
    ".Lscheduler_child_started_end:\n",
    ".globl elvaris_scheduler_child_text_end\n",
    "elvaris_scheduler_child_text_end:\n",
    ".section .user_scheduler_fault_parent_text,\"ax\"\n",
    ".globl elvaris_scheduler_fault_parent_program\n",
    "elvaris_scheduler_fault_parent_program:\n",
    "    mov eax, 15\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    jz .Lscheduler_fault_parent_failed\n",
    "    mov r13, rax\n",
    "    mov eax, 16\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    jz .Lscheduler_fault_parent_failed\n",
    "    cmp rax, r13\n",
    "    je .Lscheduler_fault_parent_failed\n",
    "    mov eax, 3\n",
    "    lea rdi, [rip + .Lscheduler_fault_child_path]\n",
    "    lea rsi, [rip + .Lscheduler_fault_child_path_end]\n",
    "    sub rsi, rdi\n",
    "    mov edx, 1\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    js .Lscheduler_fault_parent_failed\n",
    "    mov r14, rax\n",
    "    mov eax, 6\n",
    "    mov rdi, r14\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    jnz .Lscheduler_fault_parent_failed\n",
    "    mov eax, 19\n",
    "    lea rdi, [rip + .Lscheduler_fault_child_path]\n",
    "    lea rsi, [rip + .Lscheduler_fault_child_path_end]\n",
    "    sub rsi, rdi\n",
    "    lea rdx, [rip + .Lscheduler_fault_empty]\n",
    "    xor ecx, ecx\n",
    "    int 0x80\n",
    "    test rax, rax\n",
    "    js .Lscheduler_fault_parent_failed\n",
    "    mov r12, rax\n",
    "    mov eax, 14\n",
    "    mov rdi, r12\n",
    "    int 0x80\n",
    "    cmp rax, 255\n",
    "    jne .Lscheduler_fault_parent_failed\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_fault_status]\n",
    "    lea rdx, [rip + .Lscheduler_fault_status_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov eax, 14\n",
    "    mov rdi, r12\n",
    "    int 0x80\n",
    "    cmp rax, -1\n",
    "    jne .Lscheduler_fault_parent_failed\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_fault_reap]\n",
    "    lea rdx, [rip + .Lscheduler_fault_reap_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov eax, 2\n",
    "    xor edi, edi\n",
    "    int 0x80\n",
    ".Lscheduler_fault_parent_failed:\n",
    "    mov eax, 2\n",
    "    mov edi, 99\n",
    "    int 0x80\n",
    "    ud2\n",
    ".Lscheduler_fault_child_path:\n",
    "    .ascii \"/bin/scheduler-fault-child\"\n",
    ".Lscheduler_fault_child_path_end:\n",
    ".Lscheduler_fault_empty:\n",
    ".Lscheduler_fault_status:\n",
    "    .ascii \"scheduler: fault wait returned status=255\\n\"\n",
    ".Lscheduler_fault_status_end:\n",
    ".Lscheduler_fault_reap:\n",
    "    .ascii \"scheduler: fault child reaped once\\n\"\n",
    ".Lscheduler_fault_reap_end:\n",
    ".globl elvaris_scheduler_fault_parent_text_end\n",
    "elvaris_scheduler_fault_parent_text_end:\n",
    ".section .user_scheduler_fault_child_text,\"ax\"\n",
    ".globl elvaris_scheduler_fault_child_program\n",
    "elvaris_scheduler_fault_child_program:\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_fault_child_started]\n",
    "    lea rdx, [rip + .Lscheduler_fault_child_started_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov ecx, 500000000\n",
    ".Lscheduler_fault_child_work:\n",
    "    dec ecx\n",
    "    jnz .Lscheduler_fault_child_work\n",
    "    ud2\n",
    "    mov eax, 1\n",
    "    mov edi, 1\n",
    "    lea rsi, [rip + .Lscheduler_fault_child_resumed]\n",
    "    lea rdx, [rip + .Lscheduler_fault_child_resumed_end]\n",
    "    sub rdx, rsi\n",
    "    int 0x80\n",
    "    mov eax, 2\n",
    "    xor edi, edi\n",
    "    int 0x80\n",
    ".Lscheduler_fault_child_started:\n",
    "    .ascii \"scheduler: fault child running\\n\"\n",
    ".Lscheduler_fault_child_started_end:\n",
    ".Lscheduler_fault_child_resumed:\n",
    "    .ascii \"scheduler: fault child resumed\\n\"\n",
    ".Lscheduler_fault_child_resumed_end:\n",
    ".globl elvaris_scheduler_fault_child_text_end\n",
    "elvaris_scheduler_fault_child_text_end:\n",
);

unsafe extern "C" {
    static elvaris_scheduler_parent_program: u8;
    static elvaris_scheduler_parent_text_end: u8;
    static elvaris_scheduler_child_program: u8;
    static elvaris_scheduler_child_text_end: u8;
    static elvaris_scheduler_fault_parent_program: u8;
    static elvaris_scheduler_fault_parent_text_end: u8;
    static elvaris_scheduler_fault_child_program: u8;
    static elvaris_scheduler_fault_child_text_end: u8;
}

pub fn parent_payload() -> &'static [u8] {
    unsafe {
        let start = core::ptr::addr_of!(elvaris_scheduler_parent_program) as usize;
        let end = core::ptr::addr_of!(elvaris_scheduler_parent_text_end) as usize;
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}

pub fn child_payload() -> &'static [u8] {
    unsafe {
        let start = core::ptr::addr_of!(elvaris_scheduler_child_program) as usize;
        let end = core::ptr::addr_of!(elvaris_scheduler_child_text_end) as usize;
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}

pub fn fault_parent_payload() -> &'static [u8] {
    unsafe {
        let start = core::ptr::addr_of!(elvaris_scheduler_fault_parent_program) as usize;
        let end = core::ptr::addr_of!(elvaris_scheduler_fault_parent_text_end) as usize;
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}

pub fn fault_child_payload() -> &'static [u8] {
    unsafe {
        let start = core::ptr::addr_of!(elvaris_scheduler_fault_child_program) as usize;
        let end = core::ptr::addr_of!(elvaris_scheduler_fault_child_text_end) as usize;
        core::slice::from_raw_parts(start as *const u8, end - start)
    }
}
