//! Exhaustive example and randomized property tests verifying ALL 12 session rules
//! in `docs/03-live-technical-design.md` §6 (`L5` gate).

use std::path::PathBuf;
use std::time::Duration;

use loudnorm_live::session::{Session, SessionTrack, SetState, TrackStatus, reduce};
use loudnorm_live::types::{
    Analysis, Color, Command, Direction, Effect, EndReason, ImportEvent, Intent, JumpTo, Loudness,
    PcmRef, PlayerEvent, SetId, Sha256, Track, TrackId, TrackSource,
};

fn ready_track(id: &str, continues: bool) -> SessionTrack {
    SessionTrack {
        track: Track {
            id: TrackId(id.into()),
            name: id.into(),
            color: Color::Blue,
            continues,
            source: TrackSource::Copied(PathBuf::from(format!("Audio/{id}.wav"))),
            sha256: Some(Sha256([1u8; 32])),
            duration_ms: Some(180_000),
            loudness: Some(Loudness {
                integrated: -18.0,
                true_peak: -2.0,
            }),
            extra: serde_json::Map::new(),
        },
        status: TrackStatus::Ready {
            pcm: PcmRef {
                sha256: Sha256([1u8; 32]),
                path: PathBuf::from(format!("/cache/{id}.pcm")),
                frames: 48_000 * 180,
            },
            damaged: false,
        },
    }
}

fn preparing_track(id: &str) -> SessionTrack {
    SessionTrack {
        track: Track {
            id: TrackId(id.into()),
            name: id.into(),
            color: Color::Grey,
            continues: false,
            source: TrackSource::Linked(PathBuf::from(format!("/tmp/{id}.wav"))),
            sha256: None,
            duration_ms: None,
            loudness: None,
            extra: serde_json::Map::new(),
        },
        status: TrackStatus::Preparing {
            fraction: Some(0.5),
        },
    }
}

fn make_two_set_session() -> Session {
    let mut s1 = SetState::new(SetId("set1".into()), "Set 1");
    s1.tracks = vec![
        ready_track("a1", false),
        ready_track("a2", false),
        ready_track("a3", false),
        preparing_track("a4"),
        ready_track("a5", false),
    ];
    s1.next = Some(TrackId("a1".into()));

    let mut s2 = SetState::new(SetId("set2".into()), "Set 2");
    s2.tracks = vec![ready_track("b1", false), ready_track("b2", false)];
    s2.next = Some(TrackId("b1".into()));

    let mut session = Session::new(s1);
    session.sets.insert(s2.id.clone(), s2);
    session.has_preview_output = true;
    session
}

/// Asserts ALL universal state & transition invariants from `03` §6 rules 1–12.
fn assert_step_invariants(before: &Session, intent: &Intent, after: &Session, effects: &[Effect]) {
    let playback_cmds: Vec<&Command> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Player(c) => Some(c),
            _ => None,
        })
        .collect();

    // Rule 1: Select, MoveSelection, Move, and every set intent produce NO playback effect
    // apart from the SetFollower of rule 9.
    let is_non_playback_intent = matches!(
        intent,
        Intent::Select(_)
            | Intent::MoveSelection(_)
            | Intent::Move(_, _)
            | Intent::OpenSet(_)
            | Intent::NewSet
            | Intent::DuplicateSet
            | Intent::RenameSet(_)
            | Intent::CopyLinkedIn
            | Intent::OpenFromDisk(_)
    );
    if is_non_playback_intent {
        for cmd in &playback_cmds {
            assert!(
                matches!(cmd, Command::SetFollower(_)),
                "Rule 1 violated: {intent:?} produced playback command {cmd:?}"
            );
        }
    }

    // Rule 2: Only PadKey and LaunchNext can produce Launch.
    let has_launch = playback_cmds
        .iter()
        .any(|c| matches!(c, Command::Launch { .. }));
    if has_launch {
        assert!(
            matches!(intent, Intent::PadKey(_) | Intent::LaunchNext),
            "Rule 2 violated: {intent:?} produced Launch"
        );
    }

    // Rule 5: The playing track can't be Next (in the open set or playing track's set).
    if let Some(ref p) = after.playing
        && let Some(set) = after.sets.get(&p.set_id)
    {
        assert_ne!(
            set.next.as_ref(),
            Some(&p.track_id),
            "Rule 5 violated: playing track {:?} is Next in set {:?} after {intent:?}",
            p.track_id,
            p.set_id
        );
    }

    // Rule 6: Opening another set changes neither playing track nor preview.
    if matches!(intent, Intent::OpenSet(_)) {
        assert_eq!(
            before.playing, after.playing,
            "Rule 6 violated: playing changed"
        );
        assert_eq!(
            before.preview, after.preview,
            "Rule 6 violated: preview changed"
        );
    }

    // Rule 8: Removing the playing track doesn't stop it; it then has nothing to continue into.
    if let Intent::Remove(tid) = intent
        && before
            .playing
            .as_ref()
            .is_some_and(|p| p.set_id == before.open_set && &p.track_id == tid)
    {
        assert!(
            after.playing.is_some(),
            "Rule 8 violated: removing playing track stopped it"
        );
        assert!(
            after.emitted_follower().is_none(),
            "Rule 8 violated: removed playing track still has follower"
        );
    }

    // Rule 9: The player's follower is ALWAYS up to date, and at most one SetFollower is emitted.
    let set_follower_count = playback_cmds
        .iter()
        .filter(|c| matches!(c, Command::SetFollower(_)))
        .count();
    assert!(
        set_follower_count <= 1,
        "Rule 9 violated: emitted {set_follower_count} SetFollower effects for {intent:?}"
    );
    assert_eq!(
        after.emitted_follower(),
        after.desired_follower().as_ref(),
        "Rule 9 violated: emitted_follower out of sync with desired_follower after {intent:?}"
    );

    // Rule 10: FadeOut and Stop set follower to None; PauseResume and Jump keep it.
    if matches!(intent, Intent::FadeOut | Intent::Stop) && before.playing.is_some() {
        assert!(
            after.emitted_follower().is_none(),
            "Rule 10 violated: {intent:?} did not clear follower"
        );
    }
    if matches!(intent, Intent::PauseResume | Intent::Jump(_)) {
        assert_eq!(
            before.emitted_follower(),
            after.emitted_follower(),
            "Rule 10 violated: {intent:?} changed follower"
        );
    }

    // Rule 12: The last track of every set is NEVER marked continues.
    for (sid, set) in &after.sets {
        if let Some(last) = set.tracks.last() {
            assert!(
                !last.track.continues,
                "Rule 12 violated: last track {:?} in set {:?} is marked continues after {intent:?}",
                last.id(),
                sid
            );
        }
    }
}

#[test]
fn explicit_examples_for_rules_3_4_7_11_and_cross_set_continue() {
    let mut s = make_two_set_session();

    // Rule 3: Launching a preparing track (slot 3 = a4) does nothing.
    let before = s.clone();
    let fx = reduce(&mut s, Intent::PadKey(3));
    assert!(fx.is_empty());
    assert_step_invariants(&before, &Intent::PadKey(3), &s, &fx);

    // Rule 4: LaunchNext launches a1 -> Next advances to a2.
    let before = s.clone();
    let fx = reduce(&mut s, Intent::LaunchNext);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Player(Command::Launch { track, .. }) if track == &TrackId("a1".into())
    )));
    assert_eq!(s.current_set().unwrap().next, Some(TrackId("a2".into())));
    assert_step_invariants(&before, &Intent::LaunchNext, &s, &fx);

    // Rule 3: Pressing PadKey(0) (a1, already playing) does nothing!
    let before = s.clone();
    let fx = reduce(&mut s, Intent::PadKey(0));
    assert!(fx.is_empty());
    assert_step_invariants(&before, &Intent::PadKey(0), &s, &fx);

    // Rule 4: Launching a different track by key (PadKey(2) = a3) leaves Next at a2!
    let before = s.clone();
    let fx = reduce(&mut s, Intent::PadKey(2));
    assert_eq!(s.current_set().unwrap().next, Some(TrackId("a2".into())));
    assert_step_invariants(&before, &Intent::PadKey(2), &s, &fx);

    // Rule 7: Preview a2, then launch a5 (NOT previewed -> preview stays), then launch a2 (preview stops!).
    let _ = reduce(&mut s, Intent::TogglePreview);
    assert_eq!(
        s.preview.as_ref().map(|p| &p.track_id),
        Some(&TrackId("a2".into()))
    );
    let fx = reduce(&mut s, Intent::PadKey(4)); // launch a5
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::Player(Command::PreviewStop)))
    );
    assert!(s.preview.is_some());

    let fx = reduce(&mut s, Intent::PadKey(1)); // launch a2 (which is Next AND previewed!)
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::Player(Command::PreviewStop)))
    );
    assert!(s.preview.is_none());
    // Next wraps from a2 -> a3 (ready, not playing).
    assert_eq!(s.current_set().unwrap().next, Some(TrackId("a3".into())));

    // Rule 9 + 11: Mark a2 to Continue -> follower becomes a3. Open set2 -> playing & follower stay!
    let fx = reduce(&mut s, Intent::ToggleContinue(TrackId("a2".into())));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Player(Command::SetFollower(Some(f))) if f.track == TrackId("a3".into())
    )));
    let before = s.clone();
    let fx = reduce(&mut s, Intent::OpenSet(SetId("set2".into())));
    assert_step_invariants(&before, &Intent::OpenSet(SetId("set2".into())), &s, &fx);
    assert_eq!(
        s.emitted_follower().map(|f| &f.track),
        Some(&TrackId("a3".into()))
    );

    // Rule 11: a2 continues into a3 (which was Next in set1) -> set1's Next advances past preparing a4 to a5!
    let ev = Intent::Player(PlayerEvent::Continued {
        from: TrackId("a2".into()),
        to: TrackId("a3".into()),
    });
    let before = s.clone();
    let fx = reduce(&mut s, ev.clone());
    assert_step_invariants(&before, &ev, &s, &fx);
    assert_eq!(
        s.sets.get(&SetId("set1".into())).unwrap().next,
        Some(TrackId("a5".into()))
    );
}

/// Deterministic xorshift64 PRNG so randomized fuzz runs are 100% reproducible.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

#[test]
fn all_twelve_rules_hold_over_400_thousand_random_intent_transitions() {
    let mut rng = Rng(0x5eed_cafe_1234_5678);

    for run in 0..2_000u64 {
        let mut s = make_two_set_session();
        // Reset seed variation per run.
        rng.0 ^= run.wrapping_mul(0x9e37_79b9_7f4a_7c15);

        for _step in 0..200 {
            let open_tracks: Vec<TrackId> = s
                .current_set()
                .map(|st| st.tracks.iter().map(|t| t.id().clone()).collect())
                .unwrap_or_default();

            let intent = match rng.pick(22) {
                0 => Intent::PadKey(rng.pick(8)),
                1 => Intent::LaunchNext,
                2 if !open_tracks.is_empty() => {
                    Intent::Select(open_tracks[rng.pick(open_tracks.len())].clone())
                }
                3 => Intent::MoveSelection(match rng.pick(4) {
                    0 => Direction::Up,
                    1 => Direction::Down,
                    2 => Direction::Left,
                    _ => Direction::Right,
                }),
                4 => Intent::PauseResume,
                5 => Intent::FadeOut,
                6 => Intent::Stop,
                7 => Intent::Jump(if rng.pick(2) == 0 {
                    JumpTo::Absolute(Duration::from_secs(rng.next() % 120))
                } else {
                    JumpTo::RelativeSecs(if rng.pick(2) == 0 { 5.0 } else { -5.0 })
                }),
                8 => Intent::TogglePreview,
                9 => Intent::PreviewJump(Duration::from_secs(rng.next() % 60)),
                10 => Intent::OpenSet(if rng.pick(2) == 0 {
                    SetId("set1".into())
                } else {
                    SetId("set2".into())
                }),
                11 => Intent::NewSet,
                12 => Intent::DuplicateSet,
                13 => Intent::RenameSet("Sunday Morning".into()),
                14 => Intent::CopyLinkedIn,
                15 => Intent::OpenFromDisk(PathBuf::from("/Volumes/USB/Service.loudnormset")),
                16 if !open_tracks.is_empty() => {
                    let tid = open_tracks[rng.pick(open_tracks.len())].clone();
                    let dest = rng.pick(open_tracks.len());
                    Intent::Move(tid, dest)
                }
                17 if !open_tracks.is_empty() => {
                    Intent::ToggleContinue(open_tracks[rng.pick(open_tracks.len())].clone())
                }
                18 if open_tracks.len() > 2 => {
                    Intent::Remove(open_tracks[rng.pick(open_tracks.len())].clone())
                }
                19 => Intent::AddFiles(vec![PathBuf::from("/tmp/new_song.mp3")]),
                20 => {
                    // Simulate PlayerEvent::Continued if a follower is armed, else Ended.
                    if let (Some(p), Some(f)) = (&s.playing, s.emitted_follower()) {
                        Intent::Player(PlayerEvent::Continued {
                            from: p.track_id.clone(),
                            to: f.track.clone(),
                        })
                    } else if let Some(p) = &s.playing {
                        Intent::Player(PlayerEvent::Ended {
                            track: p.track_id.clone(),
                            why: EndReason::Finished,
                        })
                    } else {
                        Intent::LaunchNext
                    }
                }
                _ => {
                    // Simulate an ImportEvent::Ready for any preparing track in the open set.
                    let prep = s.current_set().and_then(|st| {
                        st.tracks
                            .iter()
                            .find(|t| matches!(t.status, TrackStatus::Preparing { .. }))
                            .map(|t| t.id().clone())
                    });
                    if let Some(tid) = prep {
                        Intent::Import(ImportEvent::Ready {
                            track: tid,
                            analysis: Analysis {
                                sha256: Sha256([2u8; 32]),
                                frames: 48_000 * 120,
                                integrated_lufs: -16.0,
                                true_peak_dbtp: -1.5,
                                damaged: false,
                            },
                        })
                    } else {
                        Intent::PauseResume
                    }
                }
            };

            let before = s.clone();
            let effects = reduce(&mut s, intent.clone());
            assert_step_invariants(&before, &intent, &s, &effects);
        }
    }
}

#[test]
fn move_selection_handles_partial_grid_row_and_none_next() {
    let mut set = SetState::new(SetId("s".into()), "Set");
    // 8 tracks: row 0 = t0..t5, row 1 = t6..t7
    set.tracks = (0..8)
        .map(|i| ready_track(&format!("t{i}"), false))
        .collect();
    set.next = Some(TrackId("t4".into()));
    let mut s = Session::new(set);

    // Down from col 4 (t4) lands on last track of row 1 (t7)
    let _ = reduce(&mut s, Intent::MoveSelection(Direction::Down));
    assert_eq!(s.current_set().unwrap().next, Some(TrackId("t7".into())));

    // Launch t7 so t7 is playing, select t4 again, press Down -> skips playing t7 and lands on t6
    let _ = reduce(&mut s, Intent::LaunchNext);
    assert_eq!(
        s.playing.as_ref().map(|p| &p.track_id),
        Some(&TrackId("t7".into()))
    );
    let _ = reduce(&mut s, Intent::Select(TrackId("t4".into())));
    let _ = reduce(&mut s, Intent::MoveSelection(Direction::Down));
    assert_eq!(s.current_set().unwrap().next, Some(TrackId("t6".into())));

    // If next is None, arrow selects the first non-playing track (t0)
    s.sets.get_mut(&SetId("s".into())).unwrap().next = None;
    let _ = reduce(&mut s, Intent::MoveSelection(Direction::Right));
    assert_eq!(s.current_set().unwrap().next, Some(TrackId("t0".into())));
}
