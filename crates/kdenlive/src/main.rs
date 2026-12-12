//! kdenlive-starter: writes a Kdenlive starter project from a YAML description.

use kdenlive::{generate, FfProbe, GuessProbe, Options, Probe, Spec};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: kdenlive-starter <show.yaml> [-o <project.kdenlive>] [--no-probe]

Writes a Kdenlive project from a YAML description of the show.

  -o, --output <file>  where to write the project (default: the YAML's name with .kdenlive)
      --no-probe       don't open the media files (they're on a NAS that isn't mounted here);
                       lengths come from the YAML instead
  -h, --help           show this help
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("kdenlive-starter: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut probe_files = true;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                print!("{USAGE}");
                return Ok(());
            }
            Some("-o" | "--output") => {
                output = Some(args.next().ok_or("-o needs a file name")?.into());
            }
            Some("--no-probe") => probe_files = false,
            Some(s) if s.starts_with('-') => return Err(format!("unknown option {s}\n\n{USAGE}")),
            _ if input.is_none() => input = Some(arg.into()),
            _ => return Err(format!("only one YAML file, please\n\n{USAGE}")),
        }
    }
    let input = input.ok_or_else(|| format!("no YAML file given\n\n{USAGE}"))?;
    let output = output.unwrap_or_else(|| input.with_extension("kdenlive"));

    let text = std::fs::read_to_string(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let mut spec = Spec::from_yaml(&text).map_err(|e| format!("{}: {e}", input.display()))?;

    // Relative folders in the YAML are relative to the YAML file.
    let yaml_dir = absolute(input.parent().unwrap_or(Path::new("")));
    spec.media_root = Some(match spec.media_root.take() {
        Some(root) => yaml_dir.join(root),
        None => yaml_dir.clone(),
    });
    let project_dir = absolute(output.parent().unwrap_or(Path::new("")));
    spec.project_folder = Some(match spec.project_folder.take() {
        Some(folder) => yaml_dir.join(folder),
        None => project_dir.clone(),
    });
    // Paths in the project are written relative to where it is saved.
    spec.saved_in = Some(project_dir);

    let probe: &dyn Probe = if probe_files { &FfProbe } else { &GuessProbe };
    let project = generate(&spec, probe, &Options::default()).map_err(|e| e.to_string())?;
    for warning in &project.warnings {
        eprintln!("warning: {warning}");
    }
    std::fs::write(&output, project.xml).map_err(|e| format!("{}: {e}", output.display()))?;
    println!("wrote {}", output.display());
    Ok(())
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}
