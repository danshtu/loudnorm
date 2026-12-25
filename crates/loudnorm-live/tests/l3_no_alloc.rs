//! Proves the audio callback never allocates or deallocates (`03` §2, `05` §2 L3 gate)
//! using a custom counting `#[global_allocator]` instead of `assert_no_alloc` (BSD-1-Clause).

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use loudnorm_live::fake::RecordingOutput;
use loudnorm_live::player::PlayerCore;
use loudnorm_live::types::{Command, Follower, PcmRef, Sha256, TrackId};

struct CountingAlloc;

static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCS: AtomicUsize = AtomicUsize::new(0);

#[expect(
    unsafe_code,
    reason = "GlobalAlloc is an unsafe trait required to prove zero allocations in the audio callback"
)]
// SAFETY: Delegates directly to `std::alloc::System` with identical layout invariants,
// updating only lock-free atomic counters.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: forwarded directly to System allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNTING.load(Ordering::Relaxed) {
            DEALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: forwarded directly to System allocator.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn write_pcm(path: &std::path::Path, frames: usize, amp: f32) -> PcmRef {
    let mut raw = Vec::with_capacity(frames * 8);
    for i in 0..frames {
        let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * amp;
        raw.extend_from_slice(&s.to_le_bytes());
        raw.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, raw).unwrap();
    PcmRef {
        sha256: Sha256([(frames & 0xff) as u8; 32]),
        path: path.to_path_buf(),
        frames: frames as u64,
    }
}

fn render_assert_no_alloc(
    bank: &loudnorm_live::fake::RecordingBank,
    id: &loudnorm_live::types::OutputId,
    buf: &mut [f32],
    blocks: usize,
    phase: &str,
) {
    ALLOCS.store(0, Ordering::SeqCst);
    DEALLOCS.store(0, Ordering::SeqCst);
    COUNTING.store(true, Ordering::SeqCst);
    for _ in 0..blocks {
        bank.render_into(id, buf);
    }
    COUNTING.store(false, Ordering::SeqCst);
    let a = ALLOCS.load(Ordering::SeqCst);
    let d = DEALLOCS.load(Ordering::SeqCst);
    assert_eq!(
        (a, d),
        (0, 0),
        "audio callback performed heap activity during {phase}: allocs={a}, deallocs={d}"
    );
}

#[test]
fn audio_callback_never_allocates_or_deallocates() {
    let dir = tempfile::tempdir().unwrap();
    let short_a = write_pcm(&dir.path().join("a.pcm"), 4096, 0.7);
    let short_b = write_pcm(&dir.path().join("b.pcm"), 4096, 0.7);

    let (output, bank) = RecordingOutput::new();
    let main_id = bank.add_device("main", "Virtual Main", 48_000, 2);
    let mut player = PlayerCore::new(output).with_sync_reader(true);
    player.handle_command(Command::SetOutputs {
        main: Some(main_id.clone()),
        preview: None,
    });
    player.handle_command(Command::SetFades {
        crossfade: Duration::from_millis(50),
        fade_out: Duration::from_millis(50),
        fade_in: false,
    });

    let mut buf = vec![0.0f32; 512 * 2];

    // Idle callback
    render_assert_no_alloc(&bank, &main_id, &mut buf, 4, "idle");

    // Launch + play + Continue transition into follower (retiring first voice without dropping it in callback!)
    player.handle_command(Command::Launch {
        track: TrackId("a".into()),
        source: short_a.clone(),
        gain_db: 0.0,
    });
    player.handle_command(Command::SetFollower(Some(Follower {
        track: TrackId("b".into()),
        source: short_b.clone(),
        gain_db: 0.0,
    })));
    render_assert_no_alloc(&bank, &main_id, &mut buf, 12, "launch+continue");
    player.poll(); // reclaim retired voice off audio thread

    // Launch overlapping voice (triggers LookAheadLimiter + crossfade) + SetGain + Jump
    player.handle_command(Command::Launch {
        track: TrackId("a".into()),
        source: short_a.clone(),
        gain_db: 0.0,
    });
    render_assert_no_alloc(&bank, &main_id, &mut buf, 2, "launch-overlap-1");
    player.handle_command(Command::Launch {
        track: TrackId("b".into()),
        source: short_b.clone(),
        gain_db: 0.0,
    });
    player.handle_command(Command::SetGain { gain_db: -3.0 });
    render_assert_no_alloc(&bank, &main_id, &mut buf, 4, "crossfade+limiter+gain");

    player.handle_command(Command::Jump {
        to: Duration::from_millis(10),
    });
    render_assert_no_alloc(&bank, &main_id, &mut buf, 4, "jump");

    player.handle_command(Command::Pause);
    render_assert_no_alloc(&bank, &main_id, &mut buf, 4, "pause");
    player.handle_command(Command::Resume);
    render_assert_no_alloc(&bank, &main_id, &mut buf, 4, "resume");

    player.handle_command(Command::FadeOut);
    render_assert_no_alloc(&bank, &main_id, &mut buf, 10, "fadeout");
    player.poll();

    player.handle_command(Command::Launch {
        track: TrackId("a".into()),
        source: short_a,
        gain_db: 0.0,
    });
    render_assert_no_alloc(&bank, &main_id, &mut buf, 2, "relaunch");
    player.handle_command(Command::Stop);
    render_assert_no_alloc(&bank, &main_id, &mut buf, 6, "stop");
    player.poll();
}
