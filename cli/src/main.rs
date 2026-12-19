mod adb;
mod agent;
mod bench;
mod canvas;
mod cli;
mod codemode;
mod compile;
mod daemon;
mod devices;
mod graph;
mod http;
mod interrupt;
mod learn;
#[allow(dead_code)]
mod maestro;
mod ocr;
mod output;
mod plan;
mod qa;
mod security;
mod selector;
mod smart;
mod steps;
mod ui;
mod watch;

#[cfg(test)]
mod tests;

pub(crate) use http::{http_request, http_request_raw};
pub(crate) use steps::step_to_action_json;

use std::process;

fn main() {
    if let Err(err) = cli::run() {
        eprintln!("{{\"ok\":false,\"error\":{}}}", http::json_escape(&err));
        process::exit(1);
    }
}
