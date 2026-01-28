use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use cr3_thumbfast::{extract_best_thumbnail, Target};

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut target_mb = 2.5f64;
    let mut range_mb: Option<(f64, f64)> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut input: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--target-mb" => {
                let value = args.next().ok_or("missing value for --target-mb")?;
                target_mb = parse_mb(&value)?;
                range_mb = None;
            }
            "--range" => {
                let value = args.next().ok_or("missing value for --range")?;
                range_mb = Some(parse_range(&value)?);
            }
            "--out" => {
                let value = args.next().ok_or("missing value for --out")?;
                out_dir = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown flag: {arg}"));
            }
            _ => {
                if input.is_some() {
                    return Err("only one input path is supported".to_string());
                }
                input = Some(PathBuf::from(arg));
            }
        }
    }

    let input = input.ok_or("missing input path")?;
    let metadata = fs::metadata(&input).map_err(|err| format!("{input:?}: {err}"))?;
    let target = if let Some((min, max)) = range_mb {
        Target::Range {
            min: mb_to_bytes(min)?,
            max: mb_to_bytes(max)?,
        }
    } else {
        Target::Closest(mb_to_bytes(target_mb)?)
    };

    if metadata.is_dir() {
        let output_root = out_dir.unwrap_or_else(|| input.join("thumbnails"));
        fs::create_dir_all(&output_root).map_err(|err| format!("{output_root:?}: {err}"))?;
        process_directory(&input, &output_root, target)
    } else if metadata.is_file() {
        let output_root = out_dir.unwrap_or_else(|| {
            input
                .parent()
                .map(|parent| parent.join("thumbnails"))
                .unwrap_or_else(|| PathBuf::from("thumbnails"))
        });
        fs::create_dir_all(&output_root).map_err(|err| format!("{output_root:?}: {err}"))?;
        let wrote = process_file(&input, None, &output_root, target)?;
        if wrote {
            println!("1 thumbnail written");
        }
        Ok(())
    } else {
        Err("input must be a file or directory".to_string())
    }
}

fn process_directory(root: &Path, output_root: &Path, target: Target) -> Result<(), String> {
    let mut stack = vec![root.to_path_buf()];
    let mut count = 0u64;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| format!("{dir:?}: {err}"))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("{dir:?}: {err}"))?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !is_cr3(&path) {
                continue;
            }
            if process_file(&path, Some(root), output_root, target)? {
                count += 1;
            }
        }
    }
    println!("{count} thumbnails written");
    Ok(())
}

fn process_file(
    input: &Path,
    root: Option<&Path>,
    output_root: &Path,
    target: Target,
) -> Result<bool, String> {
    let output_path = build_output_path(input, root, output_root);
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("{parent:?}: {err}"))?;
    }
    match extract_best_thumbnail(input, target) {
        Ok(thumb) => {
            fs::write(&output_path, thumb.bytes())
                .map_err(|err| format!("{output_path:?}: {err}"))?;
            Ok(true)
        }
        Err(err) => {
            eprintln!("{input:?}: {err}");
            Ok(false)
        }
    }
}

fn build_output_path(input: &Path, root: Option<&Path>, output_root: &Path) -> PathBuf {
    let relative = root
        .and_then(|prefix| input.strip_prefix(prefix).ok())
        .unwrap_or(input);
    let relative = if relative.is_absolute() {
        PathBuf::from(
            relative
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new("thumb")),
        )
    } else {
        relative.to_path_buf()
    };
    let mut output = output_root.join(relative);
    let stem = output
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("thumb");
    let file_name = format!("{stem}.thumb.jpg");
    output.set_file_name(file_name);
    output
}

fn is_cr3(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("cr3"))
        .unwrap_or(false)
}

fn parse_mb(value: &str) -> Result<f64, String> {
    let parsed: f64 = value
        .parse()
        .map_err(|_| format!("invalid number: {value}"))?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err(format!("invalid size: {value}"));
    }
    Ok(parsed)
}

fn parse_range(value: &str) -> Result<(f64, f64), String> {
    let mut parts = value.splitn(2, '-');
    let min = parts.next().unwrap_or("0");
    let max = parts.next().ok_or("range must be like 2.0-3.0")?;
    let min = parse_mb(min)?;
    let max = parse_mb(max)?;
    if min > max {
        return Err("range min must be <= max".to_string());
    }
    Ok((min, max))
}

fn mb_to_bytes(value: f64) -> Result<u64, String> {
    let bytes = (value * 1_000_000.0).round();
    if !bytes.is_finite() || bytes <= 0.0 {
        return Err(format!("invalid size: {value}"));
    }
    Ok(bytes as u64)
}

fn print_usage() {
    println!(
        "cr3thumb <input> [--target-mb 2.5] [--range 2.0-3.0] [--out path]\n\
Scans CR3 files and writes thumbnails into a subdirectory.\n\
Default target size is 2.5 MB (1 MB = 1,000,000 bytes)."
    );
}
