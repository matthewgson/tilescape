//! A small TOML reader: the parts of TOML that an AeroSpace-style config uses (tables, arrays of
//! tables, dotted and quoted keys, strings of all four kinds, numbers, booleans, arrays and inline
//! tables). Dates and other rarities are rejected with a line number rather than misread.

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
    Arr(Vec<Value>),
    Table(Table),
}

/// Keys in file order, so key bindings keep the order they were written in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table(pub Vec<(String, Value)>);

impl Table {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    fn entry(&mut self, key: &str) -> Option<&mut Value> {
        self.0.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    /// The table at `path`, created if missing. A path through an array of tables means its last
    /// element, as in TOML.
    fn descend(&mut self, path: &[String]) -> Result<&mut Table, String> {
        let Some((head, rest)) = path.split_first() else { return Ok(self) };
        if self.get(head).is_none() {
            self.0.push((head.clone(), Value::Table(Table::default())));
        }
        match self.entry(head) {
            Some(Value::Table(t)) => t.descend(rest),
            Some(Value::Arr(a)) => match a.last_mut() {
                Some(Value::Table(t)) => t.descend(rest),
                _ => Err(format!("'{head}' is not a table")),
            },
            _ => Err(format!("'{head}' is already set to a plain value")),
        }
    }
    fn insert(&mut self, path: &[String], v: Value) -> Result<(), String> {
        let (last, parents) = path.split_last().ok_or("empty key")?;
        let t = self.descend(parents)?;
        if t.get(last).is_some() {
            return Err(format!("'{last}' is set twice"));
        }
        t.0.push((last.clone(), v));
        Ok(())
    }
}

impl Value {
    pub fn str(&self) -> Option<&str> {
        if let Value::Str(s) = self { Some(s) } else { None }
    }
    pub fn num(&self) -> Option<f64> {
        if let Value::Num(n) = self { Some(*n) } else { None }
    }
    pub fn bool(&self) -> Option<bool> {
        if let Value::Bool(b) = self { Some(*b) } else { None }
    }
    pub fn arr(&self) -> Option<&[Value]> {
        if let Value::Arr(a) = self { Some(a) } else { None }
    }
    pub fn table(&self) -> Option<&Table> {
        if let Value::Table(t) = self { Some(t) } else { None }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

pub fn parse(text: &str) -> Result<Table, String> {
    let mut p = Parser { s: text.as_bytes(), i: 0 };
    let r = p.document();
    r.map_err(|e| {
        let line = 1 + p.s[..p.i.min(p.s.len())].iter().filter(|&&b| b == b'\n').count();
        format!("line {line}: {e}")
    })
}

impl Parser<'_> {
    fn peek(&self) -> u8 {
        self.s.get(self.i).copied().unwrap_or(0)
    }
    fn starts(&self, t: &str) -> bool {
        self.s[self.i.min(self.s.len())..].starts_with(t.as_bytes())
    }
    fn eat(&mut self, t: &str) -> bool {
        let hit = self.starts(t);
        if hit {
            self.i += t.len();
        }
        hit
    }
    fn expect(&mut self, t: &str) -> Result<(), String> {
        if self.eat(t) { Ok(()) } else { Err(format!("expected '{t}'")) }
    }
    fn blanks(&mut self) {
        while matches!(self.peek(), b' ' | b'\t') {
            self.i += 1;
        }
    }
    /// Blanks, newlines and comments.
    fn trivia(&mut self) {
        loop {
            match self.peek() {
                b' ' | b'\t' | b'\r' | b'\n' => self.i += 1,
                b'#' => {
                    while self.i < self.s.len() && self.peek() != b'\n' {
                        self.i += 1;
                    }
                }
                _ => return,
            }
        }
    }
    fn end_of_line(&mut self) -> Result<(), String> {
        self.blanks();
        if self.peek() == b'#' {
            while self.i < self.s.len() && self.peek() != b'\n' {
                self.i += 1;
            }
        }
        if self.i >= self.s.len() || matches!(self.peek(), b'\n' | b'\r') {
            Ok(())
        } else {
            Err("unexpected text after the value".into())
        }
    }

    fn document(&mut self) -> Result<Table, String> {
        let mut root = Table::default();
        let mut here: Vec<String> = vec![];
        loop {
            self.trivia();
            if self.i >= self.s.len() {
                return Ok(root);
            }
            if self.eat("[[") {
                here = self.key()?;
                self.expect("]]")?;
                let (last, parents) = here.split_last().ok_or("empty table name")?;
                let t = root.descend(parents)?;
                if t.get(last).is_none() {
                    t.0.push((last.clone(), Value::Arr(vec![])));
                }
                match t.entry(last) {
                    Some(Value::Arr(a)) => a.push(Value::Table(Table::default())),
                    _ => return Err(format!("'{last}' is not an array of tables")),
                }
            } else if self.eat("[") {
                here = self.key()?;
                self.expect("]")?;
                root.descend(&here)?;
            } else {
                let key = self.key()?;
                self.expect("=")?;
                let v = self.value()?;
                root.descend(&here)?.insert(&key, v)?;
            }
            self.end_of_line()?;
        }
    }

    fn key(&mut self) -> Result<Vec<String>, String> {
        let mut path = vec![];
        loop {
            self.blanks();
            let part = match self.peek() {
                b'"' | b'\'' => self.string()?,
                _ => {
                    let start = self.i;
                    while self.peek().is_ascii_alphanumeric() || matches!(self.peek(), b'-' | b'_') {
                        self.i += 1;
                    }
                    if start == self.i {
                        return Err("expected a key".into());
                    }
                    String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
                }
            };
            path.push(part);
            self.blanks();
            if !self.eat(".") {
                return Ok(path);
            }
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        self.blanks();
        match self.peek() {
            b'"' | b'\'' => Ok(Value::Str(self.string()?)),
            b'[' => {
                self.i += 1;
                let mut a = vec![];
                loop {
                    self.trivia();
                    if self.eat("]") {
                        return Ok(Value::Arr(a));
                    }
                    a.push(self.value()?);
                    self.trivia();
                    if !self.eat(",") {
                        self.expect("]")?;
                        return Ok(Value::Arr(a));
                    }
                }
            }
            b'{' => {
                self.i += 1;
                let mut t = Table::default();
                loop {
                    self.trivia();
                    if self.eat("}") {
                        return Ok(Value::Table(t));
                    }
                    let k = self.key()?;
                    self.expect("=")?;
                    let v = self.value()?;
                    t.insert(&k, v)?;
                    self.trivia();
                    if !self.eat(",") {
                        self.expect("}")?;
                        return Ok(Value::Table(t));
                    }
                }
            }
            _ => {
                let start = self.i;
                while self.peek().is_ascii_alphanumeric() || matches!(self.peek(), b'+' | b'-' | b'.' | b'_') {
                    self.i += 1;
                }
                let w = String::from_utf8_lossy(&self.s[start..self.i]).replace('_', "");
                match w.as_str() {
                    "true" => Ok(Value::Bool(true)),
                    "false" => Ok(Value::Bool(false)),
                    "" => Err("expected a value".into()),
                    _ => match w.parse::<f64>() {
                        Ok(n) if n.is_finite() => Ok(Value::Num(n)),
                        _ => Err(format!("cannot read the value '{w}'")),
                    },
                }
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        for (q, multi, raw) in [("'''", true, true), ("\"\"\"", true, false), ("'", false, true), ("\"", false, false)] {
            if !self.eat(q) {
                continue;
            }
            if multi && !self.eat("\r\n") {
                self.eat("\n");
            }
            let mut out: Vec<u8> = vec![];
            loop {
                if self.i >= self.s.len() || (!multi && self.peek() == b'\n') {
                    return Err("unterminated string".into());
                }
                if self.eat(q) {
                    return String::from_utf8(out).map_err(|_| "invalid UTF-8".into());
                }
                let b = self.peek();
                self.i += 1;
                if b == b'\\' && !raw {
                    self.escape(&mut out)?;
                } else {
                    out.push(b);
                }
            }
        }
        Err("expected a string".into())
    }

    #[allow(clippy::unit_arg)]
    fn escape(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        let e = self.peek();
        self.i += 1;
        let len = match e {
            b'n' => return Ok(out.push(b'\n')),
            b't' => return Ok(out.push(b'\t')),
            b'r' => return Ok(out.push(b'\r')),
            b'e' => return Ok(out.push(0x1b)),
            b'"' | b'\\' => return Ok(out.push(e)),
            b'\n' => {
                while matches!(self.peek(), b' ' | b'\t' | b'\r' | b'\n') {
                    self.i += 1;
                }
                return Ok(());
            }
            b'u' => 4,
            b'U' => 8,
            _ => return Err(format!("unknown escape '\\{}'", e as char)),
        };
        let hex = self.s.get(self.i..self.i + len).and_then(|h| std::str::from_utf8(h).ok());
        let c = hex.and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32).ok_or("bad unicode escape")?;
        self.i += len;
        out.extend(c.to_string().bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_shapes_aerospace_uses() {
        let t = parse(
            r##"
a = ['x', "y\n",] # note
[gaps]
  inner.horizontal = 6
  outer.top = [{ monitor."Built-in Retina Display" = 2 }, 34]
[mode.main.binding]
  alt-h = 'focus left'
  alt-enter = '''run
  it'''
[[on-window-detected]]
  if.app-id = 'x.y'
  run = ['layout floating']
[[on-window-detected]]
  run = []
"##,
        )
        .unwrap();
        assert_eq!(t.get("a").unwrap().arr().unwrap()[1].str(), Some("y\n"));
        let gaps = t.get("gaps").unwrap().table().unwrap();
        let top = gaps.get("outer").unwrap().table().unwrap().get("top").unwrap().arr().unwrap();
        let m = top[0].table().unwrap().get("monitor").unwrap().table().unwrap();
        assert_eq!(m.get("Built-in Retina Display").unwrap().num(), Some(2.0));
        assert_eq!(top[1].num(), Some(34.0));
        let b = t.get("mode").unwrap().table().unwrap().get("main").unwrap().table().unwrap();
        assert_eq!(b.get("binding").unwrap().table().unwrap().get("alt-enter").unwrap().str(), Some("run\n  it"));
        assert_eq!(t.get("on-window-detected").unwrap().arr().unwrap().len(), 2);
    }

    #[test]
    fn reports_the_line_of_an_error() {
        assert_eq!(parse("a = 1\nb = \n").unwrap_err(), "line 2: expected a value");
        assert!(parse("a = 1\na = 2").unwrap_err().contains("twice"));
        assert!(parse("a = 1 2").is_err());
        assert!(parse("a = 'x").is_err());
    }
}
