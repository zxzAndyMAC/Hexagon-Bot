//! Pure-std single-pass `O(N·M)` Thompson NFA bytecode VM & literal matcher (`INV-P1-SEARCH-04`).

use crate::{Error, Result};

const MAX_STATES: usize = 512;
const MAX_DEPTH: usize = 32;
const ABORT_STRIDE: usize = 1_024;
const MAX_SPANS: usize = 64;

pub(crate) fn find_literal_spans(
    line: &str,
    q: &str,
    cs: bool,
    abort: &impl Fn() -> bool,
) -> (Vec<(usize, usize)>, bool) {
    if !cs {
        let code: Vec<Inst> = q.chars().map(lit).collect();
        return BoundedRegex { code, cs }.find_all_byte_spans(line, abort);
    }
    if abort() {
        return (Vec::new(), true);
    }
    let out = line
        .match_indices(q)
        .take(MAX_SPANS)
        .map(|(s, _)| (s, s + q.len()))
        .collect();
    (out, false)
}

#[derive(Clone)]
enum Matcher {
    Class(bool, Vec<(char, char)>),
    Builtin(char),
}

impl Matcher {
    fn matches(&self, ch: char, cs: bool) -> bool {
        match self {
            Self::Class(neg, ranges) => {
                let (lo_c, hi_c, u) = (ch.to_ascii_lowercase(), ch.to_ascii_uppercase(), fold(ch));
                let hit = ranges.iter().any(|&(a, b)| {
                    let r = a..=b;
                    r.contains(&ch)
                        || (!cs && ch.is_ascii() && (r.contains(&lo_c) || r.contains(&hi_c)))
                        || (!cs && !ch.is_ascii() && (fold(a)..=fold(b)).contains(&u))
                });
                hit != *neg
            }
            Self::Builtin(b) => {
                (match b.to_ascii_lowercase() {
                    'd' => ch.is_ascii_digit(),
                    'w' => ch.is_alphanumeric() || ch == '_',
                    _ => ch.is_whitespace(),
                }) != b.is_ascii_uppercase()
            }
        }
    }
}

#[derive(Clone)]
enum Inst {
    Atom(Matcher),
    Anchor(bool),
    Split(usize, usize),
}

#[derive(Clone)]
pub(crate) struct BoundedRegex {
    code: Vec<Inst>,
    cs: bool,
}

impl BoundedRegex {
    pub(crate) fn compile(pattern: &str, cs: bool) -> Result<Self> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut p = Parser {
            c: &chars,
            p: 0,
            code: Vec::new(),
        };
        p.alt(0)?;
        (p.p == chars.len())
            .then_some(Self { code: p.code, cs })
            .ok_or(Error::Invalid)
    }

    /// True single-pass `O(N·M)` leftmost-longest NFA scanner with 1,024-char abort checks.
    pub(crate) fn find_all_byte_spans(
        &self,
        line: &str,
        abort: &impl Fn() -> bool,
    ) -> (Vec<(usize, usize)>, bool) {
        let chars: Vec<(usize, char)> = line.char_indices().collect();
        let (clen, accept) = (chars.len(), self.code.len());
        let (mut cur, mut nxt) = (vec![None; accept + 1], vec![None; accept + 1]);
        let (mut stk, mut spans, mut best) = (Vec::with_capacity(accept + 1), Vec::new(), None);
        let (mut pos, mut steps, cap) = (0usize, 0usize, clen.saturating_mul(2).max(4_096));
        while pos <= clen {
            if steps & (ABORT_STRIDE - 1) == 0 && abort() {
                return (spans, true);
            }
            steps += 1;
            if best.is_none() {
                self.eps((0, pos, pos == 0, pos == clen), &mut cur, &mut stk);
            }
            if let Some(ms) = cur[accept]
                && pos > ms
                && best.is_none_or(|(bs, be)| ms < bs || (ms == bs && pos > be))
            {
                best = Some((ms, pos));
            }
            let mut has_le = false;
            if pos < clen {
                let (ch, at_end) = (chars[pos].1, pos + 1 == clen);
                nxt.fill(None);
                for (pc, &slot) in cur.iter().enumerate() {
                    let Some(ts) = slot.filter(|&t| best.is_none_or(|(bs, _)| t <= bs)) else {
                        continue;
                    };
                    if let Some(Inst::Atom(m)) = self.code.get(pc)
                        && m.matches(ch, self.cs)
                    {
                        self.eps((pc + 1, ts, false, at_end), &mut nxt, &mut stk);
                        has_le |= best.is_some_and(|(bs, _)| ts <= bs);
                    }
                }
                std::mem::swap(&mut cur, &mut nxt);
            }
            if let Some((bs, be)) = best.filter(|_| !has_le) {
                let sb = chars.get(bs).map_or(line.len(), |&(b, _)| b);
                let eb = chars.get(be).map_or(line.len(), |&(b, _)| b);
                spans.push((sb, eb));
                if pos == clen || spans.len() >= MAX_SPANS || steps >= cap {
                    break;
                }
                (best, pos) = (None, be);
                cur.fill(None);
                continue;
            }
            pos += 1;
        }
        (spans, false)
    }

    fn eps(
        &self,
        (s, ts, bol, eol): (usize, usize, bool, bool),
        set: &mut [Option<usize>],
        stk: &mut Vec<usize>,
    ) {
        stk.clear();
        stk.push(s);
        while let Some(pc) = stk.pop() {
            let Some(slot) = set.get_mut(pc).filter(|s| !s.is_some_and(|p| p <= ts)) else {
                continue;
            };
            *slot = Some(ts);
            match self.code.get(pc) {
                Some(&Inst::Split(a, b)) => stk.extend([a, b]),
                Some(&Inst::Anchor(st)) if (st && bol) || (!st && eol) => stk.push(pc + 1),
                _ => {}
            }
        }
    }
}

fn lit(c: char) -> Inst {
    Inst::Atom(Matcher::Class(false, vec![(c, c)]))
}
fn fold(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}
fn unesc(e: char) -> char {
    match e {
        't' => '\t',
        'n' => '\n',
        'r' => '\r',
        o => o,
    }
}

struct Parser<'a> {
    c: &'a [char],
    p: usize,
    code: Vec<Inst>,
}

impl Parser<'_> {
    fn eat(&mut self, ch: char) -> bool {
        let hit = self.c.get(self.p) == Some(&ch);
        self.p += usize::from(hit);
        hit
    }
    fn next_ch(&mut self) -> Result<char> {
        let ch = *self.c.get(self.p).ok_or(Error::Invalid)?;
        self.p += 1;
        Ok(ch)
    }
    fn emit(&mut self, ins: Inst) -> Result<usize> {
        (self.code.len() < MAX_STATES)
            .then(|| {
                self.code.push(ins);
                self.code.len() - 1
            })
            .ok_or(Error::Invalid)
    }
    fn copy(&mut self, base: usize, sub: &[Inst]) -> Result<()> {
        if self.code.len() + sub.len() > MAX_STATES {
            return Err(Error::Invalid);
        }
        let d = self.code.len() as isize - base as isize;
        for ins in sub {
            self.code.push(match ins {
                Inst::Split(a, b) => {
                    Inst::Split((*a as isize + d) as usize, (*b as isize + d) as usize)
                }
                other => other.clone(),
            });
        }
        Ok(())
    }
    fn alt(&mut self, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::Invalid);
        }
        let mut start = self.code.len();
        self.seq(depth)?;
        while self.eat('|') {
            let lhs = self.code.split_off(start);
            let sp = self.emit(Inst::Split(0, 0))?;
            self.copy(start, &lhs)?;
            let jmp = self.emit(Inst::Split(0, 0))?;
            let rhs = self.code.len();
            self.seq(depth)?;
            let end = self.code.len();
            (self.code[sp], self.code[jmp], start) =
                (Inst::Split(sp + 1, rhs), Inst::Split(end, end), sp);
        }
        Ok(())
    }
    fn seq(&mut self, depth: usize) -> Result<()> {
        while self
            .c
            .get(self.p)
            .is_some_and(|ch| !matches!(ch, ')' | '|'))
        {
            let start = self.code.len();
            self.atom(depth)?;
            let Some((min, max)) = self.quant()? else {
                continue;
            };
            let sub = self.code.split_off(start);
            for _ in 0..min {
                self.copy(start, &sub)?;
            }
            for _ in 0..max.map_or(1, |hi| hi - min) {
                let sp = self.emit(Inst::Split(0, 0))?;
                self.copy(start, &sub)?;
                if max.is_none() {
                    let _ = self.emit(Inst::Split(sp, sp))?;
                }
                self.code[sp] = Inst::Split(sp + 1, self.code.len());
            }
        }
        Ok(())
    }
    fn quant(&mut self) -> Result<Option<(usize, Option<usize>)>> {
        let bounds = match self.c.get(self.p).copied() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                self.p += 1;
                let min = self.num().filter(|&v| v <= 16).ok_or(Error::Invalid)?;
                let max = if !self.eat(',') {
                    Some(min)
                } else {
                    let hi = self.num();
                    if hi.is_some_and(|v| v < min || v > 16) {
                        return Err(Error::Invalid);
                    }
                    hi
                };
                self.eat('}')
                    .then(|| {
                        self.p -= 1;
                        (min, max)
                    })
                    .ok_or(Error::Invalid)?
            }
            _ => return Ok(None),
        };
        self.p += 1;
        let _ = self.eat('?');
        let bad = self
            .c
            .get(self.p)
            .is_some_and(|n| matches!(n, '*' | '+' | '?' | '{'));
        (!bad).then_some(Some(bounds)).ok_or(Error::Invalid)
    }
    fn num(&mut self) -> Option<usize> {
        let (s, mut v) = (self.p, 0usize);
        while let Some(d) = self.c.get(self.p).and_then(|ch| ch.to_digit(10)) {
            v = v.saturating_mul(10).saturating_add(d as usize);
            self.p += 1;
        }
        (self.p > s).then_some(v)
    }
    fn atom(&mut self, depth: usize) -> Result<()> {
        let ins = match self.next_ch()? {
            '(' => {
                self.p += usize::from(self.c.get(self.p..self.p + 2) == Some(&['?', ':'])) * 2;
                self.alt(depth + 1)?;
                return self.eat(')').then_some(()).ok_or(Error::Invalid);
            }
            '[' => Inst::Atom(self.class()?),
            '.' => Inst::Atom(Matcher::Class(true, vec![('\n', '\n')])),
            ch @ ('^' | '$') => Inst::Anchor(ch == '^'),
            '\\' => match self.next_ch()? {
                e @ ('d' | 'D' | 'w' | 'W' | 's' | 'S') => Inst::Atom(Matcher::Builtin(e)),
                e => lit(unesc(e)),
            },
            '*' | '+' | '?' | '{' | ')' | '|' => return Err(Error::Invalid),
            c => lit(c),
        };
        self.emit(ins).map(|_| ())
    }
    fn class(&mut self) -> Result<Matcher> {
        let (neg, mut r) = (self.eat('^'), Vec::new());
        while let Some(&x) = self.c.get(self.p) {
            if x == ']' && !r.is_empty() {
                self.p += 1;
                return Ok(Matcher::Class(neg, r));
            }
            let lo = if self.eat('\\') {
                unesc(self.next_ch()?)
            } else {
                self.next_ch()?
            };
            let hi = if self.c.get(self.p) == Some(&'-') && self.c.get(self.p + 1) != Some(&']') {
                self.p += 1;
                if self.eat('\\') {
                    unesc(self.next_ch()?)
                } else {
                    self.next_ch()?
                }
            } else {
                lo
            };
            (lo <= hi).then(|| r.push((lo, hi))).ok_or(Error::Invalid)?;
        }
        Err(Error::Invalid)
    }
}
