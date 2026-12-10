use computer_use_contract::{serve, NoRuntime};
use std::io;

fn main() -> io::Result<()> {
    serve(io::stdin().lock(), io::stdout().lock(), NoRuntime)
}
