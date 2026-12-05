//! Turns source text into tokens.

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    Kw(&'static str),
    Op(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "if", "else", "while", "for", "in", "return", "true", "false", "nil", "and", "or", "break",
];

const OPS: &[&str] = &[
    "..", "==", "!=", "<=", ">=", "+", "-", "*", "/", "%", "<", ">", "=", "!", "(", ")", "{", "}", "[", "]", ",", ";",
];

pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\n' {
            line += 1;
            i += 1;
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if c.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let is_float = i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit();
            if is_float {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let f: f64 = src[start..i].parse().map_err(|_| format!("line {line}: bad float"))?;
                out.push(Token {
                    tok: Tok::Float(f),
                    line,
                });
            } else {
                let n: i64 = src[start..i]
                    .parse()
                    .map_err(|_| format!("line {line}: integer literal too large"))?;
                out.push(Token { tok: Tok::Int(n), line });
            }
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            let tok = match KEYWORDS.iter().find(|k| **k == word) {
                Some(k) => Tok::Kw(k),
                None => Tok::Ident(word.to_string()),
            };
            out.push(Token { tok, line });
        } else if c == b'"' {
            i += 1;
            let mut s = String::new();
            loop {
                match bytes.get(i) {
                    None => return Err(format!("line {line}: unterminated string")),
                    Some(b'"') => break,
                    Some(b'\\') => {
                        let e = bytes.get(i + 1).copied().unwrap_or(b'\\');
                        s.push(match e {
                            b'n' => '\n',
                            b't' => '\t',
                            other => other as char,
                        });
                        i += 2;
                    }
                    Some(_) => {
                        let ch = src[i..].chars().next().unwrap_or('?');
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
            }
            i += 1;
            out.push(Token { tok: Tok::Str(s), line });
        } else {
            let op = OPS.iter().find(|o| src[i..].starts_with(**o));
            match op {
                Some(o) => {
                    out.push(Token { tok: Tok::Op(o), line });
                    i += o.len();
                }
                None => return Err(format!("line {line}: unexpected character {:?}", c as char)),
            }
        }
    }
    out.push(Token { tok: Tok::Eof, line });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_mixed_tokens() {
        let t: Vec<Tok> = lex("let x = 1.5 + 2; // c\n\"a\\n\" .. x<=3")
            .unwrap()
            .into_iter()
            .map(|t| t.tok)
            .collect();
        assert_eq!(
            t,
            vec![
                Tok::Kw("let"),
                Tok::Ident("x".into()),
                Tok::Op("="),
                Tok::Float(1.5),
                Tok::Op("+"),
                Tok::Int(2),
                Tok::Op(";"),
                Tok::Str("a\n".into()),
                Tok::Op(".."),
                Tok::Ident("x".into()),
                Tok::Op("<="),
                Tok::Int(3),
                Tok::Eof
            ]
        );
    }
}
