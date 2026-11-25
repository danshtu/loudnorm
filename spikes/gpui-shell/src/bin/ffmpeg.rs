//! Placeholder sidecar named `ffmpeg[.exe]`. It only proves that the app can
//! find and run a bundled executable; it is not FFmpeg.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("-version") {
        println!(
            "ffmpeg version 0.0-loudnorm-spike-placeholder ({} {})",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        println!("This is a placeholder sidecar for the Loudnorm GPUI spike, not FFmpeg.");
    } else {
        eprintln!("placeholder ffmpeg: only -version is supported");
        std::process::exit(1);
    }
}
