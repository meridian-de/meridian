//! Arithmetic expressions typed into Search: numbers with + − × ÷, % for the
//! remainder, ^ for powers and brackets, worked out as they are typed.

/// Evaluates `text` when it is an arithmetic expression: at least one operation on
/// numbers, and nothing else.
pub fn evaluate(text: &str) -> Option<f64> {
    let tokens = tokens(text)?;
    if !tokens
        .iter()
        .any(|token| matches!(token, Token::Operator(_)))
    {
        return None;
    }
    let mut parser = Parser {
        tokens,
        at: 0,
        depth: 0,
    };
    let value = parser.sum()?;
    (parser.at == parser.tokens.len() && value.is_finite()).then_some(value)
}

/// A result as it is copied: no more places than it needs, at most ten.
pub fn written(value: f64) -> String {
    let text = format!("{value:.10}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Number(f64),
    Operator(char),
    Open,
    Close,
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&next) = chars.peek() {
        match next {
            ' ' => {
                chars.next();
            }
            '0'..='9' | '.' | ',' => {
                let mut number = String::new();
                while let Some(&digit) = chars.peek() {
                    match digit {
                        '0'..='9' => number.push(digit),
                        '.' | ',' => number.push('.'),
                        _ => break,
                    }
                    chars.next();
                }
                tokens.push(Token::Number(number.parse().ok()?));
            }
            '+' | '-' | '−' | '*' | '×' | 'x' | '/' | '÷' | '%' | '^' => {
                let operator = match next {
                    '−' => '-',
                    '×' | 'x' => '*',
                    '÷' => '/',
                    other => other,
                };
                tokens.push(Token::Operator(operator));
                chars.next();
            }
            '(' => {
                tokens.push(Token::Open);
                chars.next();
            }
            ')' => {
                tokens.push(Token::Close);
                chars.next();
            }
            _ => return None,
        }
    }
    Some(tokens)
}

/// The deepest brackets, signs and powers nest in a sum worked out: no
/// sum anyone means comes near, and each level is a call deeper on the
/// shell's stack.
const MOST_DEPTH: usize = 64;

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

impl Parser {
    fn nested(&mut self, inner: fn(&mut Self) -> Option<f64>) -> Option<f64> {
        if self.depth == MOST_DEPTH {
            return None;
        }
        self.depth += 1;
        let value = inner(self);
        self.depth -= 1;
        value
    }

    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.at).copied()
    }

    fn operator(&mut self, among: &[char]) -> Option<char> {
        match self.peek() {
            Some(Token::Operator(operator)) if among.contains(&operator) => {
                self.at += 1;
                Some(operator)
            }
            _ => None,
        }
    }

    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        while let Some(operator) = self.operator(&['+', '-']) {
            let next = self.product()?;
            value = if operator == '+' {
                value + next
            } else {
                value - next
            };
        }
        Some(value)
    }

    fn product(&mut self) -> Option<f64> {
        let mut value = self.signed()?;
        while let Some(operator) = self.operator(&['*', '/', '%']) {
            let next = self.signed()?;
            value = match operator {
                '*' => value * next,
                '/' => value / next,
                _ => value % next,
            };
        }
        Some(value)
    }

    fn signed(&mut self) -> Option<f64> {
        match self.operator(&['-', '+']) {
            Some('-') => Some(-self.nested(Self::signed)?),
            Some(_) => self.nested(Self::signed),
            None => self.power(),
        }
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if self.operator(&['^']).is_some() {
            return Some(base.powf(self.nested(Self::signed)?));
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<f64> {
        let token = self.peek()?;
        self.at += 1;
        match token {
            Token::Number(number) => Some(number),
            Token::Open => {
                let value = self.nested(Self::sum)?;
                (self.peek() == Some(Token::Close)).then(|| {
                    self.at += 1;
                    value
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worked(text: &str) -> Option<String> {
        evaluate(text).map(written)
    }

    #[test]
    fn sums_follow_the_usual_order() {
        assert_eq!(worked("12*3+4").as_deref(), Some("40"));
        assert_eq!(worked("(1 + 2) × 3").as_deref(), Some("9"));
        assert_eq!(worked("2^3^2").as_deref(), Some("512"));
        assert_eq!(worked("-2^2").as_deref(), Some("-4"));
        assert_eq!(worked("2^-1").as_deref(), Some("0.5"));
        assert_eq!(worked("7 % 4").as_deref(), Some("3"));
        assert_eq!(worked("1/3").as_deref(), Some("0.3333333333"));
        assert_eq!(worked("0,5 + 1.25").as_deref(), Some("1.75"));
    }

    #[test]
    fn what_is_not_a_sum_is_left_alone() {
        for text in [
            "firefox",
            "2048",
            "",
            "1 +",
            "(1 + 2",
            "1 / 0",
            "2 apples + 3",
        ] {
            assert_eq!(worked(text), None, "{text}");
        }
    }

    #[test]
    fn a_sum_nested_past_any_meant_is_none() {
        for nesting in ["(", "-", "+", "2^"] {
            let text = format!("{}1+1", nesting.repeat(100_000));
            assert_eq!(worked(&text), None, "{nesting}");
        }
        assert_eq!(worked("-(-(2^3))").as_deref(), Some("8"));
        let deepest = format!("{}1+1{}", "(".repeat(63), ")".repeat(63));
        assert_eq!(worked(&deepest).as_deref(), Some("2"));
    }
}
