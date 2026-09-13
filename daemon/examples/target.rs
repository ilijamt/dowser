//! E2E target: holds known values on the heap and obeys stdin commands.
use std::io::{BufRead, Write};
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

/// Static data pointing at the heap counter, as games keep pointers to their objects. The
/// non-zero magic puts it in .data (mapped from the binary), not .bss.
struct Root {
    _magic: AtomicU64,
    counter: AtomicPtr<i32>,
}
static ROOT: Root = Root {
    _magic: AtomicU64::new(0xd0_5e_4d_0e),
    counter: AtomicPtr::new(ptr::null_mut()),
};

fn main() {
    // Lets any process of this user trace it, as with yama ptrace_scope 1 (the Steam
    // Deck) only parents may otherwise; the game needs none of this, dowserd runs as root.
    #[cfg(target_os = "linux")]
    // SAFETY: prctl with two integer arguments.
    unsafe {
        libc::prctl(libc::PR_SET_PTRACER, libc::PR_SET_PTRACER_ANY, 0, 0, 0);
    }
    // Boxed so the values live in writable heap memory that dowserd can scan.
    let mut counter = Box::into_raw(Box::new(123_456_i32));
    ROOT.counter.store(counter, Ordering::SeqCst);
    let health = Box::into_raw(Box::new(87.5_f32));

    let mut out = std::io::stdout();
    writeln!(out, "pid={}", std::process::id()).unwrap();
    writeln!(out, "root={:p}", &ROOT.counter).unwrap();
    writeln!(out, "ready").unwrap();
    out.flush().unwrap();

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        // SAFETY: the pointers come from Box::into_raw and are never freed.
        // Volatile access because dowserd writes to this memory from outside.
        unsafe {
            match line.trim() {
                "inc" => ptr::write_volatile(counter, ptr::read_volatile(counter).wrapping_add(1)),
                "print" => {
                    writeln!(
                        out,
                        "counter={} health={}",
                        ptr::read_volatile(counter),
                        ptr::read_volatile(health)
                    )
                    .unwrap();
                    out.flush().unwrap();
                }
                // A new object at another address, as when a game reloads a level.
                "move" => {
                    let moved = Box::into_raw(Box::new(ptr::read_volatile(counter)));
                    ptr::write_bytes(counter, 0, 1);
                    counter = moved;
                    ROOT.counter.store(counter, Ordering::SeqCst);
                }
                "quit" => break,
                _ => {}
            }
        }
    }
}
