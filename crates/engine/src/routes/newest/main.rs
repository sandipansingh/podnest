//! A tiny program that runs inside Caddy's container, as Caddy's own user and with no other right.
//! `build.rs` compiles it, and `handover.rs` says what it is for.
//!
//! While Caddy changes its config, two of its sockets listen on the same port, and Linux shares new
//! connections between them. Programs of one user may tell Linux how: this joins the sockets of a
//! port for a moment and leaves the rule "always the second one". The second one is the newest. If
//! there is only one, Linux takes that. The rule stays as long as Caddy listens on the port.
//!
//! Arguments: `4` or `6` for the kind of Caddy's socket, and the port. It has no standard library,
//! so that it runs in every image and weighs nothing. It ends with the number of the step that
//! failed.

#![no_std]
#![no_main]

use core::{
    arch::{asm, global_asm},
    panic::PanicInfo,
};

#[cfg(target_arch = "x86_64")]
global_asm!(".globl _start", "_start:", "mov rdi, rsp", "and rsp, -16", "call start");
#[cfg(target_arch = "aarch64")]
global_asm!(".globl _start", "_start:", "mov x0, sp", "bl start");

#[cfg(target_arch = "x86_64")]
mod number {
    pub const SOCKET: usize = 41;
    pub const BIND: usize = 49;
    pub const LISTEN: usize = 50;
    pub const SETSOCKOPT: usize = 54;
    pub const EXIT: usize = 60;
}
#[cfg(target_arch = "aarch64")]
mod number {
    pub const SOCKET: usize = 198;
    pub const BIND: usize = 200;
    pub const LISTEN: usize = 201;
    pub const SETSOCKOPT: usize = 208;
    pub const EXIT: usize = 93;
}

/// Asks Linux. Below zero, the answer is an error.
unsafe fn ask(number: usize, [a, b, c, d, e]: [usize; 5]) -> isize {
    let answer: isize;
    #[cfg(target_arch = "x86_64")]
    unsafe {
        asm!("syscall", inlateout("rax") number as isize => answer, in("rdi") a, in("rsi") b,
            in("rdx") c, in("r10") d, in("r8") e, lateout("rcx") _, lateout("r11") _,
            options(nostack));
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("svc 0", in("x8") number, inlateout("x0") a as isize => answer, in("x1") b,
            in("x2") c, in("x3") d, in("x4") e, options(nostack));
    }
    answer
}

fn end(code: usize) -> ! {
    loop {
        unsafe { ask(number::EXIT, [code, 0, 0, 0, 0]) };
    }
}

fn must(step: usize, answer: isize) -> usize {
    if answer < 0 {
        end(step);
    }
    answer as usize
}

/// One command for the filter of packets, as in <linux/filter.h>.
#[repr(C)]
struct Command {
    code: u16,
    jump: [u8; 2],
    value: u32,
}

#[repr(C)]
struct Program {
    length: u16,
    commands: *const Command,
}

const STREAM: usize = 1;
/// The level of a socket itself, and its options.
const SOCKET: usize = 1;
const REUSE_ADDRESS: usize = 2;
const REUSE_PORT: usize = 15;
const ATTACH: usize = 51;
/// The level of IPv6.
const IPV6: usize = 41;
const ONLY_IPV6: usize = 26;

/// `stack` holds the number of arguments and then where each one is, with the program's own name
/// first. Each ends with a zero.
#[unsafe(no_mangle)]
unsafe extern "C" fn start(stack: *const usize) -> ! {
    if unsafe { *stack } != 3 {
        end(1);
    }
    let argument = |at| unsafe { *stack.add(at) as *const u8 };
    let is_6 = unsafe { *argument(2) } == b'6';
    let mut port: u16 = 0;
    let mut digit = argument(3);
    while let now @ b'0'..=b'9' = unsafe { *digit } {
        port = port.wrapping_mul(10).wrapping_add(u16::from(now - b'0'));
        digit = unsafe { digit.add(1) };
    }

    let family: u16 = if is_6 { 10 } else { 2 };
    let socket = must(2, unsafe { ask(number::SOCKET, [family as usize, STREAM, 0, 0, 0]) });
    let set = |step, level, option, value: *const u8, size| {
        let words = [socket, level, option, value as usize, size];
        must(step, unsafe { ask(number::SETSOCKOPT, words) });
    };
    let [on, off] = [1u32, 0].map(u32::to_ne_bytes);
    set(3, SOCKET, REUSE_ADDRESS, on.as_ptr(), 4);
    set(3, SOCKET, REUSE_PORT, on.as_ptr(), 4);
    if is_6 {
        // As Caddy's: for IPv4 too.
        set(3, IPV6, ONLY_IPV6, off.as_ptr(), 4);
    }

    // The family, the port, and zeros for "any address". Linux takes one size for both kinds.
    let mut address = [0u16; 14];
    address[0] = family;
    address[1] = port.to_be();
    let size = if is_6 { 28 } else { 16 };
    must(4, unsafe { ask(number::BIND, [socket, address.as_ptr() as usize, size, 0, 0]) });

    // "Return 1", which is the second one, counted from 0.
    let command = Command { code: 6, jump: [0, 0], value: 1 };
    let program = Program { length: 1, commands: &command };
    // Until it ends, this one is the newest itself. With `net.ipv4.tcp_migrate_req=1`, which
    // Caddy's container has, Linux hands a visit that lands here on to Caddy. A short queue.
    must(5, unsafe { ask(number::LISTEN, [socket, 0, 0, 0, 0]) });
    let program = (&raw const program).cast();
    set(6, SOCKET, ATTACH, program, size_of::<Program>());
    end(0)
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    end(99)
}
