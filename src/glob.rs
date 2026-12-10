enum Tok {
    Lit(char),
    Any,
    Star,
    Set(bool, Vec<(char, char)>),
}

fn compile(pattern: &str) -> Vec<Tok> {
    let c: Vec<char> = pattern.chars().collect();
    let (mut toks, mut i) = (Vec::new(), 0);
    while i < c.len() {
        i += 1;
        toks.push(match c[i - 1] {
            '*' => Tok::Star,
            '?' => Tok::Any,
            '[' => {
                let mut j = i + (c.get(i) == Some(&'!')) as usize;
                j += (c.get(j) == Some(&']')) as usize;
                while j < c.len() && c[j] != ']' {
                    j += 1;
                }
                if j >= c.len() {
                    Tok::Lit('[')
                } else {
                    let negate = c[i] == '!';
                    let body = &c[i + negate as usize..j];
                    let (mut ranges, mut k) = (Vec::new(), 0);
                    while k < body.len() {
                        let range = k + 2 < body.len() && body[k + 1] == '-';
                        ranges.push((body[k], body[if range { k + 2 } else { k }]));
                        k += if range { 3 } else { 1 };
                    }
                    i = j + 1;
                    Tok::Set(negate, ranges)
                }
            }
            ch => Tok::Lit(ch),
        });
    }
    toks
}

fn matches_one(tok: &Tok, ch: char) -> bool {
    match tok {
        Tok::Lit(c) => *c == ch,
        Tok::Any => true,
        Tok::Set(negate, ranges) => ranges.iter().any(|&(a, b)| a <= ch && ch <= b) != *negate,
        Tok::Star => false,
    }
}

fn glob(toks: &[Tok], name: &str) -> bool {
    let s: Vec<char> = name.chars().collect();
    let (mut p, mut i, mut star, mut mark) = (0, 0, None, 0);
    while i < s.len() {
        if matches!(toks.get(p), Some(Tok::Star)) {
            star = Some(p);
            mark = i;
            p += 1;
        } else if toks.get(p).is_some_and(|t| matches_one(t, s[i])) {
            p += 1;
            i += 1;
        } else if let Some(sp) = star {
            p = sp + 1;
            mark += 1;
            i = mark;
        } else {
            return false;
        }
    }
    toks[p..].iter().all(|t| matches!(t, Tok::Star))
}

#[derive(Default)]
pub struct Filter {
    include: Vec<Vec<Tok>>,
    exclude: Vec<Vec<Tok>>,
    prefixes: Vec<String>,
}

impl Filter {
    pub fn include(&mut self, pattern: &str) {
        let literal = pattern.find(['*', '?', '[']).unwrap_or(pattern.len());
        self.prefixes.push(pattern[..literal].to_string());
        self.include.push(compile(pattern));
    }

    pub fn exclude(&mut self, pattern: &str) {
        self.exclude.push(compile(pattern));
    }

    pub fn prefixes(&self) -> Vec<String> {
        match self.prefixes.is_empty() {
            true => vec!["/".to_string()],
            false => self.prefixes.clone(),
        }
    }

    pub fn wants(&self, name: &str) -> bool {
        !name.contains("/.schema/")
            && (self.include.is_empty() || self.include.iter().any(|p| glob(p, name)))
            && !self.exclude.iter().any(|p| glob(p, name))
    }
}
