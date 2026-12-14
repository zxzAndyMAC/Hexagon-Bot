//! Fixed viewport. Keep incomplete UTF-8 across reads. Store glyphs, not
//! executable terminal controls, and emit only touched rows on each pull.
use std::collections::VecDeque;
const ROWS: usize = 24;
const COLS: usize = 80;
pub(super) struct Screen {
    rows: VecDeque<Vec<char>>,
    changed: [bool; ROWS],
    x: usize,
    y: usize,
    pending: Vec<u8>,
}
impl Default for Screen {
    fn default() -> Self {
        Self {
            rows: vec![vec![]; ROWS].into(),
            changed: [false; ROWS],
            x: 0,
            y: 0,
            pending: vec![],
        }
    }
}
impl Screen {
    pub fn flush(&mut self) -> Vec<(usize, String)> {
        self.changed
            .iter_mut()
            .enumerate()
            .filter_map(|(y, dirty)| {
                if std::mem::take(dirty) {
                    Some((y, self.rows[y].iter().collect()))
                } else {
                    None
                }
            })
            .collect()
    }
    fn down(&mut self) {
        if self.y + 1 == ROWS {
            let mut old = self.rows.pop_front().unwrap_or_default();
            old.clear();
            self.rows.push_back(old);
            self.changed.fill(true)
        } else {
            self.y += 1
        }
    }
    pub fn put(&mut self, b: u8, out: &mut Vec<u8>) {
        if b.is_ascii() {
            self.pending.clear()
        }
        self.pending.push(b);
        let c = match std::str::from_utf8(&self.pending) {
            Ok(s) => s.chars().next().unwrap_or_default(),
            Err(e) if e.error_len().is_none() && self.pending.len() < 4 => return,
            Err(_) => {
                self.pending.clear();
                return;
            }
        };
        self.pending.clear();
        if matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            || (c.is_control() && !matches!(b, 8 | 9 | 10 | 13))
        {
            return;
        }
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        match c {
            '\n' => self.down(),
            '\r' => self.x = 0,
            '\t' => self.x = ((self.x / 8 + 1) * 8).min(COLS - 1),
            '\x08' => self.x = self.x.saturating_sub(1),
            _ => {
                if self.x >= COLS {
                    self.x = 0;
                    self.down()
                }
                let row = &mut self.rows[self.y];
                if row.len() <= self.x {
                    row.resize(self.x + 1, ' ')
                }
                row[self.x] = c;
                self.x += 1;
                self.changed[self.y] = true;
            }
        }
    }
    pub fn control(&mut self, bytes: &[u8], code: u8) {
        let Ok(params) = std::str::from_utf8(bytes) else {
            return;
        };
        let mut args = params
            .split(';')
            .map(|s| s.parse::<u16>().unwrap_or_default() as usize);
        let mode = args.next().unwrap_or_default();
        let n = mode.max(1);
        match code {
            b'A' => self.y = self.y.saturating_sub(n),
            b'B' => self.y = (self.y + n).min(ROWS - 1),
            b'C' => self.x = (self.x + n).min(COLS - 1),
            b'D' => self.x = self.x.saturating_sub(n),
            b'H' | b'f' => {
                self.x = args.next().unwrap_or(1).saturating_sub(1).min(COLS - 1);
                self.y = (n - 1).min(ROWS - 1)
            }
            b'K' => {
                let row = &mut self.rows[self.y];
                match mode {
                    0 => row.truncate(self.x),
                    1 => row.iter_mut().take(self.x + 1).for_each(|c| *c = ' '),
                    2 => row.clear(),
                    _ => return,
                }
                self.changed[self.y] = true
            }
            b'J' if mode == 2 => {
                for row in &mut self.rows {
                    row.clear()
                }
                self.changed.fill(true)
            }
            _ => {}
        }
    }
}
