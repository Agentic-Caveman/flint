use super::ast::Word;

/// Parse operators before interpolation. Expansions can never inject operators,
/// and the executor evaluates only the selected side of a short circuit.
#[derive(Debug)]
pub enum TestExpr<'a> {
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    Atom(&'a [Word]),
}
pub fn parse_test(words: &[Word]) -> Result<TestExpr<'_>, String> {
    struct Parser<'a>(&'a [Word]);
    impl<'a> Parser<'a> {
        fn take(&mut self, op: &str) -> bool {
            if self.0.first().is_some_and(|w| w.raw == op) {
                self.0 = &self.0[1..];
                true
            } else {
                false
            }
        }
        fn primary(&mut self) -> Result<TestExpr<'a>, String> {
            if self.take("!") {
                return Ok(TestExpr::Not(Box::new(self.primary()?)));
            }
            if self.take("(") {
                let inside = self.or()?;
                if !self.take(")") {
                    return Err("expected ')' in [[ ]]".into());
                }
                return Ok(inside);
            }
            let mut len = 0;
            for word in self.0 {
                if matches!(word.raw.as_str(), "&&" | "||" | ")") {
                    break;
                }
                len += 1;
            }
            if !(1..=3).contains(&len) {
                return Err("expected operand or comparison in [[ ]]".into());
            }
            let (atom, rest) = self.0.split_at(len);
            self.0 = rest;
            Ok(TestExpr::Atom(atom))
        }
        fn and(&mut self) -> Result<TestExpr<'a>, String> {
            let mut expr = self.primary()?;
            while self.take("&&") {
                expr = TestExpr::And(Box::new(expr), Box::new(self.primary()?));
            }
            Ok(expr)
        }
        fn or(&mut self) -> Result<TestExpr<'a>, String> {
            let mut expr = self.and()?;
            while self.take("||") {
                expr = TestExpr::Or(Box::new(expr), Box::new(self.and()?));
            }
            Ok(expr)
        }
    }
    let mut p = Parser(words);
    let result = p.or()?;
    if !p.0.is_empty() {
        return Err("unexpected token in [[ ]]".into());
    }
    Ok(result)
}
