#![forbid(unsafe_code)]
//! Evaluate the expression on an entry matching the protected predicate.
//! A negative path filter suppresses output, but only prune prevents descent.
use super::super::{is_safe_skill_discovery_find, skill_discovery_operand};

#[derive(Default)]
pub(crate) struct Find {
    pub paths: Vec<String>,
    pub max_depth: Option<usize>,
    pub excluded: Option<usize>,
    pub prune: bool,
}

#[derive(Clone, Copy)]
struct Outcome {
    yes: bool,
    no: bool,
    prints: bool,
    pruned: bool,
}
const TEST: Outcome = Outcome {
    yes: true,
    no: true,
    prints: false,
    pruned: false,
};

struct Parser<'a> {
    args: &'a [String],
    pos: usize,
    output: bool,
    plan: Find,
}
impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.args.get(self.pos).map(String::as_str)
    }
    fn take(&mut self) -> Option<&str> {
        let i = self.pos;
        self.pos += 1;
        self.args.get(i).map(String::as_str)
    }

    fn expression(&mut self, depth: usize) -> Option<Outcome> {
        (depth <= 32).then_some(())?;
        let mut left = self.and(depth)?;
        while matches!(self.peek(), Some("-o" | "-or")) {
            self.pos += 1;
            let right = self.and(depth)?;
            left = Outcome {
                yes: left.yes || left.no && right.yes,
                no: left.no && right.no,
                prints: left.prints || left.no && right.prints,
                pruned: left.pruned || !left.yes && right.pruned,
            };
        }
        Some(left)
    }
    fn and(&mut self, depth: usize) -> Option<Outcome> {
        let mut left = self.primary(depth)?;
        while !matches!(self.peek(), None | Some(")" | "-o" | "-or")) {
            if matches!(self.peek(), Some("-a" | "-and")) {
                self.pos += 1;
            }
            let right = self.primary(depth)?;
            left = Outcome {
                yes: left.yes && right.yes,
                no: left.no || left.yes && right.no,
                prints: left.prints || left.yes && right.prints,
                pruned: left.pruned || !left.no && right.pruned,
            };
        }
        Some(left)
    }
    fn primary(&mut self, depth: usize) -> Option<Outcome> {
        let neg = matches!(self.peek(), Some("!" | "-not"));
        self.pos += usize::from(neg);
        let mut out = match self.take()? {
            "(" => {
                let inner = self.expression(depth + 1)?;
                (self.take()? == ")").then_some(inner)?
            }
            "-print" | "-print0" | "-ls" => {
                self.output = true;
                Outcome {
                    no: false,
                    prints: true,
                    ..TEST
                }
            }
            "-prune" => Outcome {
                no: false,
                pruned: true,
                ..TEST
            },
            "-path" | "-name" => {
                let index = self.pos;
                let path = self.args[index - 1] == "-path";
                match (path, self.take()?, neg) {
                    (true, "*/.git/*" | "*/.git" | ".git" | "./.git/*", true)
                    | (false, ".git", false) => {
                        self.plan.excluded.replace(index).is_none().then_some(())?;
                        self.plan.prune = !path;
                        Outcome { no: false, ..TEST }
                    }
                    _ => TEST,
                }
            }
            "-iname" | "-ipath" | "-regex" | "-iregex" | "-type" | "-size" | "-mtime" => {
                self.take()?;
                TEST
            }
            "-empty" => {
                self.plan.max_depth = None;
                TEST
            }
            _ => return None,
        };
        if neg {
            std::mem::swap(&mut out.yes, &mut out.no);
        }
        Some(out)
    }
}

pub(crate) fn parse(args: &[String]) -> Option<Find> {
    let mut p = Parser {
        args,
        pos: 0,
        output: false,
        plan: Find::default(),
    };
    while matches!(p.peek(), Some("-P" | "-E" | "-x")) {
        p.pos += 1;
    }
    while p
        .peek()
        .is_some_and(|a| !a.starts_with('-') && !matches!(a, "!" | "(" | ")"))
    {
        p.plan.paths.push(args[p.pos].clone());
        p.pos += 1;
    }
    if p.plan.paths.is_empty() {
        p.plan.paths.push(".".into());
    }
    if p.plan.paths.iter().any(|s| skill_discovery_operand(s)) {
        return is_safe_skill_discovery_find(args).then_some(p.plan);
    }
    let mut can_prune = true;
    while matches!(p.peek(), Some("-maxdepth" | "-mindepth" | "-depth")) {
        match p.take()? {
            "-maxdepth" => {
                let n = p.take()?.parse::<u32>().ok()?;
                p.plan
                    .max_depth
                    .replace(n as usize)
                    .is_none()
                    .then_some(())?;
            }
            "-mindepth" => {
                p.take()?.parse::<u32>().ok()?;
                can_prune = false;
            }
            _ => can_prune = false,
        }
        if matches!(p.peek(), Some("-a" | "-and")) {
            p.pos += 1;
            p.peek()?;
        }
    }
    if p.peek().is_some() {
        let out = p.expression(0)?;
        (p.pos == args.len()).then_some(())?;
        if p.plan.excluded.is_some() {
            (!out.prints && (p.output || !out.yes)).then_some(())?;
            (!p.plan.prune || can_prune && out.pruned).then_some(())?;
        }
    }
    Some(p.plan)
}
