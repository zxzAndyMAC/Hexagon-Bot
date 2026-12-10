// Dedicated test executable. Normal computer-use-mcp has no fixture or owner channel.
#[cfg(unix)]
#[path = "facade/cases.rs"]
mod cases;
#[cfg(unix)]
#[path = "facade/host.rs"]
mod host;
#[cfg(unix)]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--fixture") {
        cases::child();
        return;
    }
    cases::run()
}
#[cfg(not(unix))]
fn main() {}
