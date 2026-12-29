mod ai;
mod alerts;
mod app;
mod attention;
mod changes;
mod cli;
mod config;
mod discovery;
mod facts;
mod gh;
mod git;
mod github;
mod history;
mod index;
mod proc;
mod redact;
mod render;
mod repo;
mod secret;
mod service;
mod stale;
mod store;
mod style;
mod timefmt;
mod voice;
mod watch;

#[cfg(test)]
mod tests;

use std::io;

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let env = app::Env::from_process();
    let stdout = io::stdout();
    // Do not hold stderr's global lock across app::run: worker threads write
    // live TTY progress directly to io::stderr() via StderrProgress.
    let mut stderr = io::stderr();
    let code = app::run(&args, &env, &mut stdout.lock(), &mut stderr);
    std::process::exit(code);
}
