use std::path::PathBuf;

use crate::error::AppError;
use crate::operational_store::legacy_import;

const USAGE: &str = "usage: loopdeck store import [--path <dir>] [--dry-run]";

pub fn run_store_cli(args: Vec<String>) -> i32 {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if matches!(args.as_slice(), ["--help"] | ["import", "--help"]) {
        println!("{USAGE}");
        return 0;
    }
    let (path, dry_run) = match parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("loopdeck store: {error}\n{USAGE}");
            return 2;
        }
    };
    match import(path, dry_run) {
        Ok(report) => {
            println!("{report}");
            0
        }
        Err(error) => {
            eprintln!("loopdeck store: {error}");
            1
        }
    }
}

fn parse_args(args: &[&str]) -> Result<(Option<PathBuf>, bool), &'static str> {
    let Some((&"import", options)) = args.split_first() else {
        return Err("expected the import subcommand");
    };
    let mut path = None;
    let mut dry_run = false;
    let mut options = options.iter().copied();
    while let Some(arg) = options.next() {
        match arg {
            "--path" if path.is_none() => {
                let value = options.next().filter(|value| !value.starts_with("--"));
                path = Some(PathBuf::from(value.ok_or("--path requires a directory")?));
            }
            "--dry-run" if !dry_run => dry_run = true,
            _ => return Err("unexpected or repeated option"),
        }
    }
    Ok((path, dry_run))
}

fn import(path: Option<PathBuf>, dry_run: bool) -> Result<String, AppError> {
    let project = match path {
        Some(path) => path,
        None => std::env::current_dir()?,
    };
    let report = legacy_import::import(&project, dry_run)?;
    serde_json::to_string_pretty(&report)
        .map_err(|error| AppError::OperationalStore(error.to_string()))
}
