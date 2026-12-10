use std::{
    fs::File,
    io::Write,
    os::fd::FromRawFd,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread,
};

const CAPACITY: usize = 3;

struct Sink {
    frames: SyncSender<Vec<u8>>,
    queued: AtomicUsize,
}

static SINK: OnceLock<Sink> = OnceLock::new();

// The C adapter passes ownership of a duplicate of the child's snapshot pipe.
#[unsafe(no_mangle)]
unsafe extern "C" fn nw_snapshot_start(fd: i32) -> i32 {
    let pipe = unsafe { File::from_raw_fd(fd) };
    let (frames, pending) = sync_channel::<Vec<u8>>(CAPACITY);
    let Ok(()) = SINK.set(Sink {
        frames,
        queued: AtomicUsize::new(0),
    }) else {
        return 0;
    };
    let writer = thread::Builder::new()
        .name("snapshot-output".into())
        .spawn(move || {
            let mut pipe = pipe;
            if pipe.write_all(b"NW01").is_err() {
                std::process::exit(1);
            }
            for frame in pending {
                let length = frame.len() as u32;
                if pipe
                    .write_all(&length.to_ne_bytes())
                    .and_then(|_| pipe.write_all(&frame))
                    .is_err()
                {
                    std::process::exit(1);
                }
                SINK.get().unwrap().queued.fetch_sub(1, Ordering::Relaxed);
            }
        });
    i32::from(writer.is_ok())
}

// There is only one producer. Periodic samples leave one slot for the final frame.
#[unsafe(no_mangle)]
extern "C" fn nw_snapshot_ready(final_frame: i32) -> i32 {
    let queued = SINK.get().unwrap().queued.load(Ordering::Relaxed);
    i32::from(queued < CAPACITY - usize::from(final_frame == 0))
}

// The C adapter passes a readable frame for the duration of this call.
#[unsafe(no_mangle)]
unsafe extern "C" fn nw_snapshot_send(data: *const u8, length: u32) {
    let sink = SINK.get().unwrap();
    let frame = unsafe { std::slice::from_raw_parts(data, length as usize) }.to_vec();
    sink.queued.fetch_add(1, Ordering::Relaxed);
    if sink.frames.try_send(frame).is_err() {
        sink.queued.fetch_sub(1, Ordering::Relaxed);
    }
}
