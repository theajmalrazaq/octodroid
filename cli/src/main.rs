mod adb;
mod backend;
mod canvas;
mod cli;
mod codemode;
mod daemon;
mod devices;
mod http;
mod ocr;
mod runner;
mod security;
mod ui;
mod watch;

#[cfg(test)]
mod tests;

pub(crate) use http::http_request;

use std::process;

fn main() {
    if let Err(err) = cli::run() {
        eprintln!("{{\"ok\":false,\"error\":{}}}", http::json_escape(&err));
        process::exit(1);
    }
}
