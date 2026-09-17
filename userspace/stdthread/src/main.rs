#![feature(restricted_std)]


use std::cell::Cell;

std::thread_local! {
    static VALUE: Cell<usize> = const { Cell::new(0) };
}

fn worker(value: usize) -> usize {
    VALUE.with(|slot| {
        assert_eq!(slot.get(), 0);
        slot.set(value);
        slot.get()
    })
}

fn main() {
    use std::io::Write;

    let first = std::thread::spawn(|| worker(20));
    let second = std::thread::spawn(|| worker(22));
    let first_batch = first.join().unwrap_or(0) + second.join().unwrap_or(0);
    let third = std::thread::spawn(|| worker(20));
    let fourth = std::thread::spawn(|| worker(22));
    let result = first_batch + third.join().unwrap_or(0) + fourth.join().unwrap_or(0);
    let _ = std::io::stdout().write_all(format!("thread result {result}\n").as_bytes());
}
