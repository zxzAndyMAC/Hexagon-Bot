use computer_use_contract::serve_facade;
use computer_use_runtime::facade::Unconfigured;
use std::io;

fn main() -> io::Result<()> {
    serve_facade(io::stdin().lock(), io::stdout().lock(), &mut Unconfigured)
}
