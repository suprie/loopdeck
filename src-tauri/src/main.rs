fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("state") => {
            let code = loopdeck_lib::run_state_cli(args.collect());
            std::process::exit(code);
        }
        Some("secret-scan") => {
            let code = loopdeck_lib::run_secret_scan_cli(args.collect());
            std::process::exit(code);
        }
        Some("store") => {
            let code = loopdeck_lib::run_store_cli(args.collect());
            std::process::exit(code);
        }
        _ => loopdeck_lib::run(),
    }
}
