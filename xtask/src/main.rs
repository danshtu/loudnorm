//! Developer tasks, run as `cargo xtask <cmd>`.
//!
//! - `fetch-engine [--target <triple>]`: download the pinned ffmpeg/ffprobe
//!   from the GitHub prerelease named in `engine/engine.lock.toml` (via `gh`),
//!   verify their SHA-256, install them to `engine/bin/<triple>/`.
//! - `verify-engine [--target <triple>] [--dir <dir> [--skip-hash]]`: check an
//!   installed (or freshly built) engine against the lock and run a smoke test.
//! - `gen-fixtures`: generate test audio with the pinned ffmpeg into
//!   `fixtures/generated/` (EBU Tech 3341 tones, pink noise in every
//!   format, silence, a 0-byte and a truncated file). The generator is
//!   shared with the engine tests.

mod deps;
/// Shared with the engine tests, which generate the same files into temp
/// dirs; one implementation for both.
#[path = "../../crates/loudnorm-core/tests/common/fixtures.rs"]
#[allow(dead_code, reason = "the tests use helpers that gen-fixtures does not")]
mod fixtures;
mod lock;
mod verify;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use sha2::{Digest, Sha256};

const USAGE: &str = "\
usage: cargo xtask <command>

  fetch-engine  [--target <triple>]
  verify-engine [--target <triple>] [--dir <dir> [--skip-hash]]
  gen-fixtures

--target defaults to the host. --dir verifies binaries named by their release
asset names (as written by engine/build-ffmpeg.sh) instead of the installed
engine/bin/<triple>/ copies; --skip-hash is for builds not yet in the lock.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("fetch-engine") => Opts::parse(&args[1..], false).and_then(|o| fetch_engine(&o)),
        Some("verify-engine") => Opts::parse(&args[1..], true).and_then(|o| verify::run(&o)),
        Some("gen-fixtures") if args.len() == 1 => gen_fixtures(),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: error: {e}");
            ExitCode::FAILURE
        }
    }
}

pub struct Opts {
    pub target: String,
    pub dir: Option<PathBuf>,
    pub skip_hash: bool,
}

impl Opts {
    fn parse(args: &[String], verify: bool) -> Result<Self, String> {
        let mut target = None;
        let mut dir = None;
        let mut skip_hash = false;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--target" => target = Some(it.next().ok_or("--target needs a value")?.clone()),
                "--dir" if verify => {
                    dir = Some(PathBuf::from(it.next().ok_or("--dir needs a value")?));
                }
                "--skip-hash" if verify => skip_hash = true,
                other => return Err(format!("unknown argument {other:?}\n\n{USAGE}")),
            }
        }
        if skip_hash && dir.is_none() {
            return Err("--skip-hash is only allowed with --dir".into());
        }
        let target = match target {
            Some(t) => t,
            None => lock::host_triple()?.to_owned(),
        };
        if !lock::TARGETS.contains(&target.as_str()) {
            return Err(format!(
                "unknown target {target}; expected one of {:?}",
                lock::TARGETS
            ));
        }
        Ok(Self {
            target,
            dir,
            skip_hash,
        })
    }
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// `gh release download` attempts before `fetch-engine` gives up.
const DOWNLOAD_ATTEMPTS: u32 = 3;

fn fetch_engine(opts: &Opts) -> Result<(), String> {
    let lock = lock::load()?;
    let target = lock.target(&opts.target)?;
    let bins = target.binaries();
    for b in &bins {
        if b.sha256.is_empty() {
            return Err(format!(
                "engine.lock.toml has no {}_sha256 for {}: release {} is not pinned yet",
                b.name, opts.target, lock.ffmpeg.release_tag
            ));
        }
    }

    let install = lock::install_dir(&opts.target);
    let exe = lock::exe_suffix(&opts.target);
    let dest = |name: &str| install.join(format!("{name}{exe}"));

    if bins
        .iter()
        .all(|b| sha256_file(&dest(b.name)).is_ok_and(|h| h == b.sha256))
    {
        println!(
            "engine {} for {} already installed and verified in {}",
            lock.ffmpeg.release_tag,
            opts.target,
            install.display()
        );
        return Ok(());
    }

    // Downloads land in a staging dir next to engine/bin/<triple>/ (same file
    // system), are hash-checked there, and only then renamed into place.
    let staging = lock::repo_root()
        .join("engine/bin")
        .join(format!(".staging-{}", opts.target));
    if staging.exists() {
        std::fs::remove_dir_all(&staging)
            .map_err(|e| format!("cleaning {}: {e}", staging.display()))?;
    }
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;

    println!(
        "downloading {} assets for {} with gh",
        lock.ffmpeg.release_tag, opts.target
    );
    // Transient GitHub failures happen (seen locally and expected in CI,
    // which fetches on every job): retry with backoff.
    let mut attempt = 1;
    loop {
        let mut gh = Command::new("gh");
        gh.current_dir(lock::repo_root())
            .args([
                "release",
                "download",
                &lock.ffmpeg.release_tag,
                "--clobber",
                "--dir",
            ])
            .arg(&staging);
        for b in &bins {
            gh.args(["--pattern", b.asset]);
        }
        let status = gh
            .status()
            .map_err(|e| format!("running gh (is the GitHub CLI installed?): {e}"))?;
        if status.success() {
            break;
        }
        if attempt == DOWNLOAD_ATTEMPTS {
            return Err(format!(
                "gh release download failed {DOWNLOAD_ATTEMPTS} times (last: {status})"
            ));
        }
        let wait = std::time::Duration::from_secs(5 << (attempt - 1));
        eprintln!(
            "gh release download failed ({status}); retry {attempt}/{} in {}s",
            DOWNLOAD_ATTEMPTS - 1,
            wait.as_secs()
        );
        std::thread::sleep(wait);
        attempt += 1;
    }

    for b in &bins {
        let got_path = staging.join(b.asset);
        let got = sha256_file(&got_path)?;
        if got != b.sha256 {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!(
                "SHA-256 MISMATCH for {}\n  expected {}\n  got      {got}\nThe downloads were deleted; nothing was installed.",
                b.asset, b.sha256
            ));
        }
        println!("  {}: sha256 OK", b.asset);
    }

    std::fs::create_dir_all(&install).map_err(|e| format!("{}: {e}", install.display()))?;
    for b in &bins {
        let from = staging.join(b.asset);
        let to = dest(b.name);
        make_executable(&from)?;
        std::fs::rename(&from, &to).map_err(|e| format!("installing {}: {e}", to.display()))?;
        println!("  installed {}", to.display());
    }
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

#[cfg(unix)]
fn make_executable(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {e}", p.display()))
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<(), String> {
    Ok(())
}

/// `cargo xtask gen-fixtures`: uses `LOUDNORM_FFMPEG` if set, otherwise the
/// fetched engine for the host.
fn gen_fixtures() -> Result<(), String> {
    let ffmpeg = match std::env::var_os("LOUDNORM_FFMPEG") {
        Some(p) => PathBuf::from(p),
        None => {
            let triple = lock::host_triple()?;
            lock::install_dir(triple).join(format!("ffmpeg{}", lock::exe_suffix(triple)))
        }
    };
    if !ffmpeg.is_file() {
        return Err(format!(
            "{} not found; run `cargo xtask fetch-engine` first",
            ffmpeg.display()
        ));
    }
    let dir = lock::repo_root().join("fixtures/generated");
    for p in fixtures::generate_all(&ffmpeg, &dir)? {
        println!("  wrote {}", p.display());
    }
    Ok(())
}
