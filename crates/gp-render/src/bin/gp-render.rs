//! Thin wrapper: the whole command line lives in the library so gp-cli can reuse it.

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match gp_render::run_cli(&argv) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("gp-render: {:#}", e);
            std::process::exit(2);
        }
    }
}
