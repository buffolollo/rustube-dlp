fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = rustube_dlp::execute_args_stdio(&args);
    if code != 0 {
        std::process::exit(code);
    }
}
