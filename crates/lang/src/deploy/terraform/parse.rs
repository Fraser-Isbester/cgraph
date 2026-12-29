//! HCL, as far as it is needed to follow a value. What it cannot read is unknown, and the
//! rest of the file still counts.

const MAX_DEPTH: usize = 40;

#[derive(Debug, Default)]
pub struct Body {
    pub values: Vec<Value>,
    pub blocks: Vec<Block>,
}

#[derive(Debug)]
pub struct Value {
    pub name: String,
    pub value: Expr,
    pub line: usize,
}

#[derive(Debug)]
pub struct Block {
    pub kind: String,
    pub labels: Vec<String>,
    pub body: Body,
    pub line: usize,
}

#[derive(Debug)]
pub enum Piece {
    Text(String),
    Value(Expr),
}

#[derive(Debug)]
pub enum Expr {
    Null,
    Unknown,
    /// Numbers and booleans too.
    Text(Vec<Piece>, usize),
    List(Vec<Expr>, usize),
    Map(Vec<(Expr, Expr, usize)>, usize),
    /// `var.a["b"].c`: the first name, and the steps after it.
    Path(String, Vec<Expr>),
    /// Steps into any other value.
    In(Box<Expr>, Vec<Expr>),
    /// `==`, or `!=` when the flag is false.
    Same(Box<Expr>, Box<Expr>, bool),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    For {
        names: (Option<String>, String),
        over: Box<Expr>,
        key: Option<Box<Expr>>,
        value: Box<Expr>,
    },
    Call(String, Vec<Expr>),
}

impl Body {
    pub fn extend(&mut self, other: Body) {
        self.values.extend(other.values);
        self.blocks.extend(other.blocks);
    }

    pub fn get(&self, name: &str) -> Option<&Expr> {
        self.values.iter().find(|v| v.name == name).map(|v| &v.value)
    }

    /// Where a module call finds its module, when that is in the same repository.
    pub fn source(&self) -> Option<&str> {
        match self.get("source")? {
            Expr::Text(pieces, _) => match pieces.as_slice() {
                [Piece::Text(t)] if t.starts_with('.') => Some(t),
                _ => None,
            },
            _ => None,
        }
    }

    /// Most resources have nothing to do with containers, and need no evaluation.
    pub fn mentions_image(&self) -> bool {
        const NAMES: [&str; 5] =
            ["image", "image_uri", "image_identifier", "container_definitions", "containers"];
        self.values.iter().any(|v| NAMES.contains(&v.name.as_str()))
            || self.blocks.iter().any(|b| b.body.mentions_image())
    }
}

/// Lines are counted from `first`.
pub fn file(text: &str, first: usize) -> Body {
    let mut p = Parser { tokens: tokens(text, first + 1, 0), at: 0, depth: 0 };
    let mut out = Body::default();
    while p.at < p.tokens.len() {
        out.extend(p.body());
        p.at += 1; // A bracket too many.
    }
    out
}

#[derive(Debug)]
enum Token {
    Name(String),
    Number(String),
    Text(Vec<Piece>),
    /// Punctuation; operators of two characters become one.
    Sign(char),
    Line,
}

const EQUAL: char = '≡';
const DIFFERENT: char = '≠';
const ARROW: char = '⇒';
const OTHER: char = '∘';
const DOTS: char = '…';

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-')
}

/// `depth` counts texts inside texts.
fn tokens(text: &str, mut line: usize, depth: usize) -> Vec<(Token, usize)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let start = line;
        let after = &rest[c.len_utf8()..];
        let next = after.chars().next().unwrap_or(' ');
        let (token, left) = match c {
            '\n' => {
                line += 1;
                (Some(Token::Line), after)
            }
            '#' => (None, &rest[rest.find('\n').unwrap_or(rest.len())..]),
            '/' if next == '/' => (None, &rest[rest.find('\n').unwrap_or(rest.len())..]),
            '/' if next == '*' => {
                let end = rest.find("*/").map_or(rest.len(), |i| i + 2);
                line += rest[..end].matches('\n').count();
                (None, &rest[end..])
            }
            '"' => {
                let end = quoted(after);
                let inner = &after[..end];
                line += inner.matches('\n').count();
                let pieces = pieces(inner, start, depth, true);
                (Some(Token::Text(pieces)), after.get(end + 1..).unwrap_or_default())
            }
            '<' if after.starts_with('<') => {
                let head = &after[1..after.find('\n').unwrap_or(after.len())];
                let tag = head.trim_start_matches('-').trim();
                let body = after.get(head.len() + 2..).unwrap_or_default();
                let mut len = 0;
                let mut lines = body.split_inclusive('\n');
                let closed = lines.by_ref().take_while(|l| l.trim() != tag).map(|l| len += l.len());
                line += closed.count() + 1;
                let pieces = pieces(&body[..len], start, depth, false);
                // The closing tag's own line end is still to come.
                let left = body[len..].find('\n').map_or("", |i| &body[len + i..]);
                (Some(Token::Text(pieces)), left)
            }
            c if c.is_ascii_digit() => {
                let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '.');
                let (number, left) = rest.split_at(end.unwrap_or(rest.len()));
                (Some(Token::Number(number.to_string())), left)
            }
            c if is_name(c) && c != '-' => {
                let (name, left) = rest.split_at(rest.find(|c| !is_name(c)).unwrap_or(rest.len()));
                (Some(Token::Name(name.to_string())), left)
            }
            c if c.is_whitespace() => (None, after),
            _ => {
                let double = match (c, next) {
                    ('=', '=') => Some(EQUAL),
                    ('!', '=') => Some(DIFFERENT),
                    ('=', '>') => Some(ARROW),
                    ('&', '&') | ('|', '|') | ('<' | '>', '=') => Some(OTHER),
                    _ => None,
                };
                match double {
                    Some(d) => (Some(Token::Sign(d)), &after[1..]),
                    None if rest.starts_with("...") => (Some(Token::Sign(DOTS)), &rest[3..]),
                    None => (Some(Token::Sign(c)), after),
                }
            }
        };
        out.extend(token.map(|t| (t, start)));
        rest = left;
    }
    out
}

/// Where the closing quote is. Quotes inside `${…}` belong to the expression.
fn quoted(text: &str) -> usize {
    // For each `${` that is open, the braces in it; between them, texts inside.
    let mut open: Vec<usize> = Vec::new();
    let mut in_text = true;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        match c {
            '\\' if in_text => drop(chars.next()),
            '$' | '%' if in_text && next == Some('{') => {
                chars.next();
                open.push(0);
                in_text = false;
            }
            '"' if in_text && open.is_empty() => return i,
            '"' => in_text = !in_text,
            '{' if !in_text => *open.last_mut().expect("in an expression") += 1,
            '}' if !in_text => match open.last_mut() {
                Some(0) | None => {
                    open.pop();
                    in_text = true;
                }
                Some(n) => *n -= 1,
            },
            // A quote was never closed.
            '\n' if open.is_empty() => return i,
            _ => {}
        }
    }
    text.len()
}

/// A file for `templatefile`.
pub fn template(text: &str) -> Vec<Piece> {
    pieces(text, 0, 0, false)
}

fn pieces(text: &str, line: usize, depth: usize, escapes: bool) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(['$', '%', '\\']) {
        plain.push_str(&rest[..i]);
        let from = &rest[i..];
        if from.starts_with('\\') && escapes {
            let c = from[1..].chars().next();
            plain.extend(c.map(|c| match c {
                'n' => '\n',
                't' => '\t',
                c => c,
            }));
            rest = &from[1 + c.map_or(0, char::len_utf8)..];
        } else if from.starts_with("$${") || from.starts_with("%%{") {
            plain.push_str(&from[1..3]);
            rest = &from[3..];
        } else if from[1..].starts_with('{') {
            let end = braces(&from[2..]);
            let inner = from[2..2 + end].trim_matches('~');
            rest = from.get(3 + end..).unwrap_or_default();
            // `%{ if … }` chooses between texts; both stay.
            if from.starts_with('$') {
                if !plain.is_empty() {
                    out.push(Piece::Text(std::mem::take(&mut plain)));
                }
                out.push(Piece::Value(if depth < 4 {
                    let mut p = Parser { tokens: tokens(inner, line, depth + 1), at: 0, depth: 0 };
                    p.expression(true)
                } else {
                    Expr::Unknown
                }));
            }
        } else {
            plain.push_str(&from[..1]);
            rest = &from[1..];
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() || out.is_empty() {
        out.push(Piece::Text(plain));
    }
    out
}

/// Where the brace that ends an expression is.
fn braces(text: &str) -> usize {
    let mut open = 0usize;
    let mut skip = 0;
    for (i, c) in text.char_indices() {
        if i < skip {
            continue;
        }
        match c {
            '"' => skip = i + 2 + quoted(&text[i + 1..]),
            '{' => open += 1,
            '}' if open == 0 => return i,
            '}' => open -= 1,
            _ => {}
        }
    }
    text.len()
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    at: usize,
    depth: usize,
}

impl Parser {
    fn sign(&self) -> Option<char> {
        match self.tokens.get(self.at) {
            Some((Token::Sign(c), _)) => Some(*c),
            _ => None,
        }
    }

    fn take(&mut self, sign: char) -> bool {
        let found = self.sign() == Some(sign);
        self.at += usize::from(found);
        found
    }

    fn line(&self) -> usize {
        self.tokens.get(self.at).map_or(0, |(_, l)| *l)
    }

    fn lines(&mut self) {
        while matches!(self.tokens.get(self.at), Some((Token::Line, _))) {
            self.at += 1;
        }
    }

    fn name(&mut self) -> Option<String> {
        let Some((Token::Name(n), _)) = self.tokens.get(self.at) else { return None };
        self.at += 1;
        Some(n.clone())
    }

    /// To the end of the line, or of the brackets that this is in.
    fn give_up(&mut self) {
        let mut open = 0usize;
        while let Some((token, _)) = self.tokens.get(self.at) {
            match token {
                Token::Line if open == 0 => return,
                Token::Sign('(' | '[' | '{') => open += 1,
                Token::Sign(')' | ']' | '}') if open == 0 => return,
                Token::Sign(')' | ']' | '}') => open -= 1,
                _ => {}
            }
            self.at += 1;
        }
    }

    /// Up to the closing brace, which is left.
    fn body(&mut self) -> Body {
        let mut out = Body::default();
        self.depth += 1;
        loop {
            self.lines();
            if self.at >= self.tokens.len() || self.sign() == Some('}') {
                break;
            }
            let line = self.line();
            let Some(name) = self.name().filter(|_| self.depth < MAX_DEPTH) else {
                // Between values on one line, or nonsense.
                let before = self.at;
                if !self.take(',') {
                    self.give_up();
                    self.at += usize::from(self.at == before);
                }
                continue;
            };
            if self.take('=') {
                let value = self.expression(false);
                out.values.push(Value { name, value, line });
                continue;
            }
            let mut labels = Vec::new();
            loop {
                match self.tokens.get(self.at) {
                    Some((Token::Text(pieces), _)) => labels.push(match pieces.as_slice() {
                        [Piece::Text(t)] => t.clone(),
                        _ => String::new(),
                    }),
                    Some((Token::Name(n), _)) => labels.push(n.clone()),
                    _ => break,
                }
                self.at += 1;
            }
            if self.take('{') {
                let body = self.body();
                self.take('}');
                out.blocks.push(Block { kind: name, labels, body, line });
            } else {
                self.give_up();
            }
        }
        self.depth -= 1;
        out
    }

    /// `within` brackets, a new line does not end it.
    fn expression(&mut self, within: bool) -> Expr {
        self.depth += 1;
        let out = if self.depth < MAX_DEPTH {
            self.choice(within)
        } else {
            self.give_up();
            Expr::Unknown
        };
        self.depth -= 1;
        out
    }

    fn choice(&mut self, within: bool) -> Expr {
        let first = self.operation(within);
        self.skip(within);
        if !self.take('?') {
            return first;
        }
        let yes = self.expression(true);
        self.lines();
        if !self.take(':') {
            self.give_up();
            return Expr::Unknown;
        }
        self.lines();
        let no = self.expression(within);
        Expr::If(Box::new(first), Box::new(yes), Box::new(no))
    }

    fn skip(&mut self, within: bool) {
        if within {
            self.lines();
        }
    }

    /// One comparison is understood, anything longer is not.
    fn operation(&mut self, within: bool) -> Expr {
        let mut left = self.value(within);
        let mut count = 0;
        loop {
            self.skip(within);
            let Some(sign) = self.sign() else { return left };
            if !matches!(sign, EQUAL | DIFFERENT | OTHER | '<' | '>' | '+' | '-' | '*' | '/' | '%')
            {
                return left;
            }
            self.at += 1;
            self.lines();
            let right = self.value(within);
            count += 1;
            left = match sign {
                EQUAL | DIFFERENT if count == 1 => {
                    Expr::Same(Box::new(left), Box::new(right), sign == EQUAL)
                }
                _ => Expr::Unknown,
            };
        }
    }

    fn value(&mut self, within: bool) -> Expr {
        self.skip(within);
        let line = self.line();
        let plain = |t: String| Expr::Text(vec![Piece::Text(t)], line);
        let base = match self.tokens.get_mut(self.at) {
            Some((Token::Text(pieces), _)) => {
                let pieces = std::mem::take(pieces);
                self.at += 1;
                Expr::Text(pieces, line)
            }
            Some((Token::Number(n), _)) => {
                let n = std::mem::take(n);
                self.at += 1;
                return plain(n);
            }
            Some((Token::Name(_), _)) => {
                let name = self.name().unwrap_or_default();
                match name.as_str() {
                    "null" => return Expr::Null,
                    "true" | "false" => return plain(name),
                    _ if self.take('(') => Expr::Call(name, self.list(')')),
                    _ => Expr::Path(name, Vec::new()),
                }
            }
            Some((Token::Sign(sign), _)) => {
                let sign = *sign;
                match sign {
                    '(' => {
                        self.at += 1;
                        let inner = self.expression(true);
                        self.lines();
                        self.take(')');
                        inner
                    }
                    '[' | '{' => {
                        self.at += 1;
                        let close = if sign == '[' { ']' } else { '}' };
                        self.lines();
                        if matches!(self.tokens.get(self.at), Some((Token::Name(n), _)) if n == "for")
                        {
                            self.repeated(close)
                        } else if sign == '[' {
                            Expr::List(self.list(']'), line)
                        } else {
                            Expr::Map(self.map(), line)
                        }
                    }
                    '!' | '-' => {
                        while matches!(self.sign(), Some('!' | '-')) {
                            self.at += 1;
                        }
                        self.expression(within);
                        return Expr::Unknown;
                    }
                    _ => {
                        self.give_up();
                        return Expr::Unknown;
                    }
                }
            }
            _ => return Expr::Unknown,
        };
        self.steps(base)
    }

    fn steps(&mut self, base: Expr) -> Expr {
        let mut steps = Vec::new();
        loop {
            if self.take('.') {
                let line = self.line();
                let step = match self.tokens.get(self.at) {
                    Some((Token::Name(n) | Token::Number(n), _)) => n.clone(),
                    // `x.*.y` is a list.
                    _ => {
                        self.at += usize::from(self.sign() == Some('*'));
                        steps.push(Expr::Unknown);
                        continue;
                    }
                };
                self.at += 1;
                let step = step.split('.').map(|s| Expr::Text(vec![Piece::Text(s.into())], line));
                steps.extend(step);
            } else if self.take('[') {
                if self.take('*') {
                    steps.push(Expr::Unknown);
                } else {
                    steps.push(self.expression(true));
                }
                self.lines();
                self.take(']');
            } else {
                break;
            }
        }
        match base {
            Expr::Path(name, _) => Expr::Path(name, steps),
            base if steps.is_empty() => base,
            base => Expr::In(Box::new(base), steps),
        }
    }

    /// Past the closing bracket.
    fn list(&mut self, close: char) -> Vec<Expr> {
        let mut out = Vec::new();
        loop {
            self.lines();
            if self.at >= self.tokens.len() || self.take(close) {
                return out;
            }
            let before = self.at;
            out.push(self.expression(true));
            self.lines();
            self.take(DOTS);
            if !self.take(',') && self.sign() != Some(close) {
                self.give_up();
                self.at += usize::from(self.at == before);
            }
            if matches!(self.sign(), Some(')' | ']' | '}')) && self.sign() != Some(close) {
                return out;
            }
        }
    }

    fn map(&mut self) -> Vec<(Expr, Expr, usize)> {
        let mut out = Vec::new();
        loop {
            self.lines();
            if self.at >= self.tokens.len() || self.take('}') {
                return out;
            }
            let (before, line) = (self.at, self.line());
            let key = match self.name() {
                Some(n) => Expr::Text(vec![Piece::Text(n)], line),
                None => self.expression(false),
            };
            if self.take('=') || self.take(':') {
                self.lines();
                let value = self.expression(false);
                out.push((key, value, line));
            } else {
                self.give_up();
            }
            self.take(',');
            self.at += usize::from(self.at == before);
            if matches!(self.sign(), Some(')' | ']')) {
                return out;
            }
        }
    }

    /// `[for k, v in x : …]` and `{for … : k => v if …}`, after the bracket.
    fn repeated(&mut self, close: char) -> Expr {
        self.at += 1;
        let first = self.name();
        let second = if self.take(',') { self.name() } else { None };
        self.name(); // `in`
        let over = Box::new(self.expression(true));
        self.lines();
        self.take(':');
        let mut value = Box::new(self.expression(true));
        self.lines();
        let mut key = None;
        if self.take(ARROW) {
            key = Some(std::mem::replace(&mut value, Box::new(self.expression(true))));
            self.lines();
        }
        // Conditions are not applied, so that nothing is left out.
        while self.at < self.tokens.len() && self.sign() != Some(close) {
            let before = self.at;
            self.give_up();
            if self.at == before {
                if matches!(self.sign(), Some(')' | ']' | '}')) {
                    break;
                }
                self.at += 1;
            }
        }
        self.take(close);
        let Some(first) = first else { return Expr::Unknown };
        let names = match second {
            Some(second) => (Some(first), second),
            None => (None, first),
        };
        Expr::For { names, over, key, value }
    }
}
