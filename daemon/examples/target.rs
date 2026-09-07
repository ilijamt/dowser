//! E2E target: holds known values on the heap and obeys stdin commands.
use std::io::{BufRead, Write};
use std::ptr;

fn main() {
    // Boxed so the values live in writable heap memory that dowserd can scan.
    let counter = Box::into_raw(Box::new(123_456_i32));
    let health = Box::into_raw(Box::new(87.5_f32));

    let mut out = std::io::stdout();
    writeln!(out, "pid={}", std::process::id()).unwrap();
    writeln!(out, "ready").unwrap();
    out.flush().unwrap();

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        // SAFETY: both pointers come from Box::into_raw above and are never freed.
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
                "quit" => break,
                _ => {}
            }
        }
    }
}
