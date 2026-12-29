use reze_ops::ParamBindingSource;
use reze_types::units::{parse_angle, parse_length};
use reze_types::{AlphaMode, ClearcoatDef, ErrorCode, MaterialDef, RezeError, RezeResult};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub mod layout;

#[derive(Debug, Clone, Default)]
pub struct ParamGraph {
    pub param_to_targets: BTreeMap<String, BTreeSet<String>>,
    pub target_to_params: BTreeMap<String, BTreeSet<String>>,
}

impl ParamGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.param_to_targets.clear();
        self.target_to_params.clear();
    }

    pub fn unregister_target(&mut self, target_id: &str) {
        if let Some(old) = self.target_to_params.remove(target_id) {
            for p in old {
                if let Some(set) = self.param_to_targets.get_mut(&p) {
                    set.remove(target_id);
                    if set.is_empty() {
                        self.param_to_targets.remove(&p);
                    }
                }
            }
        }
    }

    pub fn register_target(&mut self, target_id: &str, deps: BTreeSet<String>) {
        self.unregister_target(target_id);
        for p in &deps {
            self.param_to_targets
                .entry(p.clone())
                .or_default()
                .insert(target_id.to_string());
        }
        if !deps.is_empty() {
            self.target_to_params.insert(target_id.to_string(), deps);
        }
    }

    pub fn affected_targets(&self, param_name: &str) -> Vec<String> {
        self.param_to_targets
            .get(param_name)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Collect all targets affected by `changed_params`, including transitive
    /// param->param dependencies inside `params`.
    pub fn affected_targets_transitive(
        &self,
        changed_params: &[String],
        params: &BTreeMap<String, Value>,
    ) -> Vec<String> {
        if changed_params.is_empty() || self.param_to_targets.is_empty() {
            return Vec::new();
        }
        let mut param_rev_deps: HashMap<&str, Vec<&str>> = HashMap::with_capacity(params.len());
        let mut refs_buf: Vec<&str> = Vec::new();
        for (p, v) in params {
            refs_buf.clear();
            collect_param_refs_borrowed(v, &mut refs_buf);
            for r in &refs_buf {
                param_rev_deps.entry(*r).or_default().push(p.as_str());
            }
        }

        let mut visited_params: HashSet<&str> = HashSet::with_capacity(changed_params.len() * 2);
        let mut queue: Vec<&str> = changed_params.iter().map(String::as_str).collect();
        while let Some(p) = queue.pop() {
            if !visited_params.insert(p) {
                continue;
            }
            if let Some(deps) = param_rev_deps.get(p) {
                for &d in deps {
                    if !visited_params.contains(d) {
                        queue.push(d);
                    }
                }
            }
        }

        let mut targets: BTreeSet<&str> = BTreeSet::new();
        for p in visited_params {
            if let Some(set) = self.param_to_targets.get(p) {
                for t in set {
                    targets.insert(t.as_str());
                }
            }
        }
        targets.into_iter().map(str::to_string).collect()
    }
}

fn collect_param_refs_borrowed<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
    fn inner<'a>(val: &'a Value, out: &mut Vec<&'a str>, depth: usize) {
        if depth > MAX_EXPR_DEPTH {
            return;
        }
        match val {
            Value::String(s) => {
                let mut rest = s.as_str();
                while let Some(pos) = rest.find('$') {
                    let tail = &rest[pos + 1..];
                    let len = tail
                        .bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count();
                    if len > 0 {
                        out.push(&tail[..len]);
                        rest = &tail[len..];
                    } else {
                        rest = tail;
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    inner(item, out, depth + 1);
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    inner(v, out, depth + 1);
                }
            }
            _ => {}
        }
    }
    inner(val, out, 0);
}

const MAX_EXPR_DEPTH: usize = 128;

pub fn contains_param_expr(val: &Value) -> bool {
    fn inner(val: &Value, depth: usize) -> bool {
        if depth > MAX_EXPR_DEPTH {
            return true;
        }
        match val {
            Value::String(s) => s.contains('$'),
            Value::Array(arr) => arr.iter().any(|x| inner(x, depth + 1)),
            Value::Object(map) => map.values().any(|x| inner(x, depth + 1)),
            _ => false,
        }
    }
    inner(val, 0)
}

pub fn collect_param_refs(val: &Value, out: &mut BTreeSet<String>) {
    fn inner(val: &Value, out: &mut BTreeSet<String>, depth: usize) {
        if depth > MAX_EXPR_DEPTH {
            return;
        }
        match val {
            Value::String(s) => {
                let mut rest = s.as_str();
                while let Some(pos) = rest.find('$') {
                    let after = &rest[pos + 1..];
                    let end = after
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(after.len());
                    if end > 0 {
                        out.insert(after[..end].to_string());
                    }
                    rest = &after[end..];
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    inner(item, out, depth + 1);
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    inner(v, out, depth + 1);
                }
            }
            _ => {}
        }
    }
    inner(val, out, 0);
}

/// Validates that no parameter in `params` forms a dependency cycle.
pub fn validate_params_acyclic(params: &BTreeMap<String, Value>) -> RezeResult<()> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Visiting,
        Done,
    }

    fn dfs(
        node: &str,
        params: &BTreeMap<String, Value>,
        state: &mut BTreeMap<String, State>,
        depth: usize,
    ) -> RezeResult<()> {
        if depth > MAX_EXPR_DEPTH {
            return Err(RezeError::expr("parameter dependency depth exceeded"));
        }
        if let Some(&st) = state.get(node) {
            return match st {
                State::Visiting => Err(RezeError::new(
                    ErrorCode::ExprError,
                    format!("cyclic parameter dependency involving '${node}'"),
                )),
                State::Done => Ok(()),
            };
        }
        state.insert(node.to_string(), State::Visiting);
        if let Some(val) = params.get(node) {
            let mut refs = BTreeSet::new();
            collect_param_refs(val, &mut refs);
            for r in refs {
                if !params.contains_key(&r) {
                    return Err(RezeError::new(
                        ErrorCode::ExprError,
                        format!("parameter '${node}' references undefined parameter '${r}'"),
                    ));
                }
                dfs(&r, params, state, depth + 1)?;
            }
        }
        state.insert(node.to_string(), State::Done);
        Ok(())
    }

    let mut state = BTreeMap::new();
    for k in params.keys() {
        dfs(k, params, &mut state, 0)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Ident(String),
    Param(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    Comma,
    Tilde,
    Colon,
}

fn try_parse_unit_literal(num: f64, unit: &str) -> RezeResult<f64> {
    let lower = unit.to_ascii_lowercase();
    match lower.as_str() {
        "m" | "meter" | "meters" | "cm" | "mm" | "ft" | "foot" | "feet" | "in" | "inch"
        | "inches" => parse_length(&format!("{num} {unit}")),
        "rad" | "radian" | "radians" | "deg" | "degree" | "degrees" => {
            parse_angle(&format!("{num} {unit}"))
        }
        _ => Err(RezeError::new(
            ErrorCode::ExprError,
            format!("unsupported unit literal '{unit}'"),
        )),
    }
}

fn tokenize(expr: &str) -> RezeResult<Vec<Token>> {
    let bytes = expr.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'~' | b':' => {
                tokens.push(if b == b'~' { Token::Tilde } else { Token::Colon });
                i += 1;
            }
            b'+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            b'$' => {
                i += 1;
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if i == start {
                    return Err(RezeError::new(
                        ErrorCode::ExprError,
                        format!("empty '$' parameter name in '{expr}'"),
                    ));
                }
                let name = expr[start..i].to_string();
                tokens.push(Token::Param(name));
            }
            c if c.is_ascii_digit() || c == b'.' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    let exp_pos = i;
                    i += 1;
                    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    let d_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == d_start {
                        // Not a valid exponent, rewind before 'e'
                        i = exp_pos;
                    }
                }
                let num_str = &expr[start..i];
                let num: f64 = num_str.parse().map_err(|_| {
                    RezeError::new(ErrorCode::ExprError, format!("invalid number '{num_str}'"))
                })?;
                if !num.is_finite() {
                    return Err(RezeError::new(
                        ErrorCode::ExprError,
                        format!("non-finite number '{num_str}'"),
                    ));
                }

                // Check for optional unit suffix immediately following whitespace (or directly attached)
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    let u_start = j;
                    while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    let unit = &expr[u_start..j];
                    let converted = try_parse_unit_literal(num, unit)?;
                    tokens.push(Token::Number(converted));
                    i = j;
                } else {
                    tokens.push(Token::Number(num));
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(Token::Ident(expr[start..i].to_string()));
            }
            other => {
                return Err(RezeError::new(
                    ErrorCode::ExprError,
                    format!("unexpected character '{}' in expression '{expr}'", other as char),
                ));
            }
        }
    }

    if tokens.is_empty() {
        return Err(RezeError::new(
            ErrorCode::ExprError,
            "empty parameter expression",
        ));
    }
    Ok(tokens)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    params: &'a BTreeMap<String, Value>,
    visiting: &'a mut BTreeSet<String>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let t = self.tokens.get(self.pos);
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn enter(&mut self) -> RezeResult<()> {
        self.depth += 1;
        if self.depth > MAX_EXPR_DEPTH {
            return Err(RezeError::expr("expression recursion depth exceeded"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_expr(&mut self) -> RezeResult<f64> {
        let mut lhs = self.parse_term()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Plus => {
                    self.next();
                    let rhs = self.parse_term()?;
                    lhs += rhs;
                }
                Token::Minus => {
                    self.next();
                    let rhs = self.parse_term()?;
                    lhs -= rhs;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return Err(RezeError::expr("non-finite intermediate arithmetic result"));
            }
        }
        Ok(lhs)
    }

    fn parse_term(&mut self) -> RezeResult<f64> {
        let mut lhs = self.parse_unary()?;
        while let Some(tok) = self.peek() {
            match tok {
                Token::Star => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    lhs *= rhs;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    if rhs.abs() <= 1e-15 {
                        return Err(RezeError::expr("division by zero in expression"));
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
            if !lhs.is_finite() {
                return Err(RezeError::expr("non-finite intermediate arithmetic result"));
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> RezeResult<f64> {
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.enter()?;
                let r = self.parse_unary();
                self.leave();
                r
            }
            Some(Token::Minus) => {
                self.next();
                self.enter()?;
                let v = self.parse_unary()?;
                self.leave();
                Ok(if v == 0.0 { 0.0 } else { -v })
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> RezeResult<f64> {
        let tok = self
            .next()
            .cloned()
            .ok_or_else(|| RezeError::expr("unexpected end of expression"))?;
        match tok {
            Token::Number(n) => Ok(n),
            Token::Param(name) => {
                resolve_param_scalar(&name, self.params, self.visiting, self.depth + 1)
            }
            Token::LParen => {
                self.enter()?;
                let v = self.parse_expr()?;
                self.leave();
                match self.next() {
                    Some(Token::RParen) => Ok(v),
                    _ => Err(RezeError::expr("unclosed '(' in expression")),
                }
            }
            Token::Ident(fn_name) => {
                match self.peek() {
                    Some(Token::LParen) => {
                        self.next();
                    }
                    _ => {
                        // Support pi constant if referenced
                        if fn_name.eq_ignore_ascii_case("pi") {
                            return Ok(std::f64::consts::PI);
                        }
                        return Err(RezeError::expr(format!(
                            "unexpected identifier '{fn_name}' (missing '(' or '$')"
                        )));
                    }
                }
                self.enter()?;
                if fn_name.eq_ignore_ascii_case("split") || fn_name.eq_ignore_ascii_case("sketch") {
                    let result = if fn_name.eq_ignore_ascii_case("split") {
                        self.split_layout()
                    } else {
                        self.sketch()
                    };
                    self.leave();
                    return result;
                }
                let mut args = Vec::new();
                if !matches!(self.peek(), Some(Token::RParen)) {
                    loop {
                        args.push(self.parse_expr()?);
                        match self.peek() {
                            Some(Token::Comma) => {
                                self.next();
                            }
                            Some(Token::RParen) => break,
                            _ => {
                                self.leave();
                                return Err(RezeError::expr(format!(
                                    "expected ',' or ')' in call to '{fn_name}'"
                                )));
                            }
                        }
                    }
                }
                self.next(); // consume ')'
                self.leave();
                eval_builtin_fn(&fn_name, &args)
            }
            other => Err(RezeError::expr(format!(
                "unexpected token {other:?} in expression"
            ))),
        }
    }
}

fn eval_builtin_fn(name: &str, args: &[f64]) -> RezeResult<f64> {
    let val = if name.eq_ignore_ascii_case("tangent_points") {
        layout::tangent_points(args)?
    } else if name.eq_ignore_ascii_case("min") {
        if args.is_empty() {
            return Err(RezeError::expr("min() requires at least 1 argument"));
        }
        args.iter().copied().fold(f64::INFINITY, f64::min)
    } else if name.eq_ignore_ascii_case("max") {
        if args.is_empty() {
            return Err(RezeError::expr("max() requires at least 1 argument"));
        }
        args.iter().copied().fold(f64::NEG_INFINITY, f64::max)
    } else if name.eq_ignore_ascii_case("sin") {
        if args.len() != 1 {
            return Err(RezeError::expr("sin() requires exactly 1 argument"));
        }
        args[0].sin()
    } else if name.eq_ignore_ascii_case("cos") {
        if args.len() != 1 {
            return Err(RezeError::expr("cos() requires exactly 1 argument"));
        }
        args[0].cos()
    } else if name.eq_ignore_ascii_case("sqrt") {
        if args.len() != 1 {
            return Err(RezeError::expr("sqrt() requires exactly 1 argument"));
        }
        if args[0] < 0.0 {
            return Err(RezeError::expr(format!(
                "sqrt() of negative value {}",
                args[0]
            )));
        }
        args[0].sqrt()
    } else if name.eq_ignore_ascii_case("abs") {
        if args.len() != 1 {
            return Err(RezeError::expr("abs() requires exactly 1 argument"));
        }
        args[0].abs()
    } else {
        return Err(RezeError::expr(format!(
            "unsupported expression function '{name}'"
        )));
    };
    if !val.is_finite() {
        return Err(RezeError::expr(format!(
            "non-finite result from function '{name}'"
        )));
    }
    Ok(if val == 0.0 { 0.0 } else { val })
}

fn resolve_param_scalar(
    name: &str,
    params: &BTreeMap<String, Value>,
    visiting: &mut BTreeSet<String>,
    depth: usize,
) -> RezeResult<f64> {
    if depth > MAX_EXPR_DEPTH {
        return Err(RezeError::expr("expression recursion depth exceeded"));
    }
    if !visiting.insert(name.to_string()) {
        return Err(RezeError::expr(format!(
            "cyclic parameter dependency involving '${name}'"
        )));
    }
    let res = match params.get(name) {
        None => Err(RezeError::expr(format!("undefined parameter '${name}'"))),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| RezeError::expr(format!("non-finite numeric parameter '${name}'"))),
        Some(Value::String(s)) => eval_expr_str_with_depth(s, params, visiting, depth + 1),
        Some(other) => Err(RezeError::expr(format!(
            "parameter '${name}' is not a scalar number/expression (got {other})"
        ))),
    };
    visiting.remove(name);
    res
}

fn eval_expr_str_with_depth(
    expr: &str,
    params: &BTreeMap<String, Value>,
    visiting: &mut BTreeSet<String>,
    depth: usize,
) -> RezeResult<f64> {
    if depth > MAX_EXPR_DEPTH {
        return Err(RezeError::expr("expression recursion depth exceeded"));
    }
    let tokens = tokenize(expr)?;
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        params,
        visiting,
        depth,
    };
    let val = parser.parse_expr()?;
    if parser.pos != tokens.len() {
        return Err(RezeError::expr(format!(
            "unexpected trailing token {:?} in '{expr}'",
            tokens[parser.pos]
        )));
    }
    if !val.is_finite() {
        return Err(RezeError::expr(format!(
            "expression '{expr}' evaluated to non-finite value"
        )));
    }
    Ok(if val == 0.0 { 0.0 } else { val })
}

pub fn eval_expr_str_with_visiting(
    expr: &str,
    params: &BTreeMap<String, Value>,
    visiting: &mut BTreeSet<String>,
) -> RezeResult<f64> {
    eval_expr_str_with_depth(expr, params, visiting, 0)
}

pub fn eval_expr_str(expr: &str, params: &BTreeMap<String, Value>) -> RezeResult<f64> {
    let mut visiting = BTreeSet::new();
    eval_expr_str_with_visiting(expr, params, &mut visiting)
}

fn eval_single_param_ref_name(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix('$') {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Some(rest);
        }
    }
    None
}

/// Replace each `$name` in `text` with that parameter's value in parentheses.
fn fill_params(
    text: &str,
    params: &BTreeMap<String, Value>,
    visiting: &mut BTreeSet<String>,
    depth: usize,
) -> RezeResult<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('$') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let num = eval_expr_str_with_depth(&rest[pos..pos + 1 + end], params, visiting, depth)?;
        out.push_str(&format!("({num:?})"));
        rest = &after[end..];
    }
    out.push_str(rest);
    Ok(out)
}

fn eval_expr_json_with_visiting(
    val: &Value,
    params: &BTreeMap<String, Value>,
    visiting: &mut BTreeSet<String>,
    depth: usize,
) -> RezeResult<Value> {
    if depth > MAX_EXPR_DEPTH {
        return Err(RezeError::expr("JSON expression recursion depth exceeded"));
    }
    match val {
        Value::String(s) => {
            if !s.contains('$') {
                return Ok(Value::String(s.clone()));
            }
            if let Some(name) = eval_single_param_ref_name(s) {
                if !visiting.insert(name.to_string()) {
                    return Err(RezeError::expr(format!(
                        "cyclic parameter dependency involving '${name}'"
                    )));
                }
                let res = match params.get(name) {
                    None => Err(RezeError::expr(format!("undefined parameter '${name}'"))),
                    Some(Value::Number(n)) => Ok(Value::Number(n.clone())),
                    Some(Value::String(inner)) => {
                        if eval_single_param_ref_name(inner).is_some() {
                            eval_expr_json_with_visiting(
                                &Value::String(inner.clone()),
                                params,
                                visiting,
                                depth + 1,
                            )
                        } else {
                            let num = eval_expr_str_with_depth(inner, params, visiting, depth + 1)?;
                            serde_json::Number::from_f64(num)
                                .map(Value::Number)
                                .ok_or_else(|| RezeError::expr("non-finite expression result"))
                        }
                    }
                    Some(other) => eval_expr_json_with_visiting(other, params, visiting, depth + 1),
                };
                visiting.remove(name);
                return res;
            }
            let num = eval_expr_str_with_depth(s, params, visiting, depth + 1)?;
            serde_json::Number::from_f64(num)
                .map(Value::Number)
                .ok_or_else(|| RezeError::expr("non-finite expression result"))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(eval_expr_json_with_visiting(item, params, visiting, depth + 1)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            let formulas = map.get("op").and_then(Value::as_str) == Some("formula_warp");
            for (k, v) in map {
                let resolved = match v {
                    // Formulas stay text: only their `$name`s become numbers.
                    Value::String(s) if formulas && matches!(k.as_str(), "x" | "y" | "z") => {
                        Value::String(fill_params(s, params, visiting, depth + 1)?)
                    }
                    _ => eval_expr_json_with_visiting(v, params, visiting, depth + 1)?,
                };
                out.insert(k.clone(), resolved);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

pub fn eval_expr_json(val: &Value, params: &BTreeMap<String, Value>) -> RezeResult<Value> {
    if !contains_param_expr(val) {
        return Ok(val.clone());
    }
    let mut visiting = BTreeSet::new();
    eval_expr_json_with_visiting(val, params, &mut visiting, 0)
}

pub fn reevaluate_sources(
    sources: &[ParamBindingSource],
    params: &BTreeMap<String, Value>,
) -> RezeResult<Vec<Value>> {
    validate_params_acyclic(params)?;
    let mut out = Vec::with_capacity(sources.len());
    for src in sources {
        let raw = match src {
            ParamBindingSource::Mesh { recipe_json, .. } => recipe_json,
            ParamBindingSource::Node { raw_request_json, .. } => raw_request_json,
            ParamBindingSource::Material { raw_request_json, .. } => raw_request_json,
        };
        out.push(eval_expr_json(raw, params)?);
    }
    Ok(out)
}

pub fn pbr_preset_material(
    id: &str,
    preset: &str,
    base_color_override: Option<[f32; 4]>,
) -> RezeResult<MaterialDef> {
    let key = preset.trim().to_ascii_lowercase();
    let (default_bc, metallic, roughness, emissive, alpha_mode, clearcoat, double_sided) =
        match key.as_str() {
            "steel" | "bare_steel" => (
                [0.68, 0.70, 0.74, 1.0],
                0.92,
                0.28,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "brushed_steel" | "brushed_metal" => (
                [0.72, 0.74, 0.78, 1.0],
                0.90,
                0.34,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "aluminum" | "aluminium" => (
                [0.82, 0.84, 0.86, 1.0],
                0.94,
                0.26,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "chrome" => (
                [0.88, 0.89, 0.91, 1.0],
                1.0,
                0.08,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "titanium" | "anodized_titanium" => (
                [0.52, 0.55, 0.60, 1.0],
                0.82,
                0.36,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "brass" => (
                [0.78, 0.62, 0.28, 1.0],
                0.92,
                0.28,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "bronze" => (
                [0.62, 0.45, 0.26, 1.0],
                0.88,
                0.38,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "copper" => (
                [0.84, 0.48, 0.34, 1.0],
                0.95,
                0.24,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "matte_black" | "charcoal" => (
                [0.14, 0.15, 0.17, 1.0],
                0.10,
                0.78,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "rubber" | "tire_rubber" => (
                [0.08, 0.08, 0.09, 1.0],
                0.0,
                0.86,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "paint_gloss" | "automotive_paint" => (
                [0.15, 0.35, 0.65, 1.0],
                0.18,
                0.24,
                [0.0; 3],
                AlphaMode::Opaque,
                Some(ClearcoatDef {
                    factor: 0.9,
                    roughness: 0.08,
                }),
                false,
            ),
            "paint_matte" => (
                [0.55, 0.57, 0.55, 1.0],
                0.12,
                0.68,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "desert_tan" => (
                [0.72, 0.62, 0.45, 1.0],
                0.15,
                0.68,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "aerospace_blue" => (
                [0.12, 0.30, 0.58, 1.0],
                0.35,
                0.38,
                [0.0; 3],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "glass" | "tinted_glass" => (
                [0.18, 0.24, 0.30, 0.42],
                0.05,
                0.08,
                [0.0; 3],
                AlphaMode::Blend,
                Some(ClearcoatDef {
                    factor: 1.0,
                    roughness: 0.04,
                }),
                true,
            ),
            "optical_glass" => (
                [0.08, 0.14, 0.24, 0.85],
                0.10,
                0.05,
                [0.0; 3],
                AlphaMode::Blend,
                Some(ClearcoatDef {
                    factor: 1.0,
                    roughness: 0.03,
                }),
                false,
            ),
            "emissive_white" => (
                [0.95, 0.94, 0.90, 1.0],
                0.0,
                0.25,
                [3.0, 2.9, 2.6],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "emissive_amber" => (
                [0.95, 0.65, 0.12, 1.0],
                0.0,
                0.25,
                [3.2, 1.8, 0.2],
                AlphaMode::Opaque,
                None,
                false,
            ),
            "emissive_red" => (
                [0.90, 0.10, 0.10, 1.0],
                0.0,
                0.25,
                [3.0, 0.2, 0.2],
                AlphaMode::Opaque,
                None,
                false,
            ),
            other => {
                return Err(RezeError::expr(format!(
                    "unknown pbr_preset '{other}' (supported: steel, brushed_steel, aluminum, chrome, titanium, brass, bronze, copper, matte_black, charcoal, rubber, paint_gloss, paint_matte, desert_tan, aerospace_blue, glass, optical_glass, emissive_white, emissive_amber, emissive_red)"
                )));
            }
        };

    let base_color = base_color_override.unwrap_or(default_bc);
    for c in base_color {
        if !c.is_finite() {
            return Err(RezeError::invalid("non-finite base_color in pbr_preset"));
        }
    }

    Ok(MaterialDef {
        id: id.to_string(),
        base_color,
        metallic,
        roughness,
        emissive,
        alpha_mode,
        clearcoat,
        double_sided,
        texture_id: None,
        imported: None,
    })
}

fn is_zero_vec3(v: &Value) -> bool {
    let Some(arr) = v.as_array() else {
        return false;
    };
    arr.len() == 3
        && arr
            .iter()
            .all(|x| x.as_f64().map(|n| n == 0.0).unwrap_or(false))
}

fn is_one_vec3(v: &Value) -> bool {
    let Some(arr) = v.as_array() else {
        return false;
    };
    arr.len() == 3
        && arr
            .iter()
            .all(|x| x.as_f64().map(|n| (n - 1.0).abs() == 0.0).unwrap_or(false))
}

fn is_identity_quat(v: &Value) -> bool {
    let Some(arr) = v.as_array() else {
        return false;
    };
    arr.len() == 4
        && arr[0].as_f64() == Some(0.0)
        && arr[1].as_f64() == Some(0.0)
        && arr[2].as_f64() == Some(0.0)
        && arr[3].as_f64() == Some(1.0)
}

/// Compact default-omitting JSON value normalization for v2 JSONL payloads.
pub fn compact_request_json(val: &Value) -> Value {
    fn inner(val: &Value, in_update_patch: bool) -> Value {
        match val {
            Value::Object(map) => {
                let mut out = Map::new();
                let op = map.get("op").and_then(|v| v.as_str()).unwrap_or("");
                let is_transform_node = op == "transform_node";
                let is_update_mat = op == "update_material";
                let closed_default_true = matches!(
                    op,
                    "create_mesh" | "create_mesh_ex" | "create_mesh_upsert" | "subdiv_cage"
                );
                for (k, v) in map {
                    if v.is_null() {
                        continue;
                    }
                    if !in_update_patch {
                        match k.as_str() {
                            "pivot" | "translation" if !is_transform_node && is_zero_vec3(v) => {
                                continue;
                            }
                            "emissive" | "offset" | "center_offset" if is_zero_vec3(v) => {
                                continue;
                            }
                            "scale" if !is_transform_node && is_one_vec3(v) => continue,
                            "rotation" if !is_transform_node && is_identity_quat(v) => continue,
                            "double_sided" | "validate_only" if v == &Value::Bool(false) => {
                                continue;
                            }
                            "closed" if closed_default_true && v == &Value::Bool(true) => continue,
                            "deterministic" | "cap_ends" | "rotate_instances"
                                if v == &Value::Bool(true) =>
                            {
                                continue;
                            }
                            "metallic" if v.as_f64() == Some(0.0) => continue,
                            "roughness"
                                if (op == "create_material" || op == "create_material_upsert")
                                    && v.as_f64() == Some(0.5) =>
                            {
                                continue;
                            }
                            "alpha_mode"
                                if v.as_object()
                                    .and_then(|o| o.get("mode"))
                                    .and_then(|m| m.as_str())
                                    == Some("opaque") =>
                            {
                                continue;
                            }
                            "holes" | "creases" | "tangents" | "joints" | "weights"
                                if v.as_array().map(|a| a.is_empty()).unwrap_or(false) =>
                            {
                                continue;
                            }
                            "segs"
                                if v.as_array()
                                    .map(|a| a.len() == 3 && a.iter().all(|x| x.as_u64() == Some(1)))
                                    .unwrap_or(false) =>
                            {
                                continue;
                            }
                            _ => {}
                        }
                    }
                    let child_in_patch = is_update_mat && k == "patch";
                    out.insert(k.clone(), inner(v, child_in_patch));
                }
                Value::Object(out)
            }
            Value::Array(arr) => Value::Array(arr.iter().map(|x| inner(x, false)).collect()),
            other => other.clone(),
        }
    }
    inner(val, false)
}

pub fn to_compact_jsonl_line(val: &Value) -> RezeResult<String> {
    let compacted = compact_request_json(val);
    serde_json::to_string(&compacted).map_err(|e| RezeError::parse(e.to_string()))
}

#[cfg(test)]
mod perf_and_safety_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn affected_targets_transitive_matches_legacy_and_handles_empty() {
        let mut graph = ParamGraph::new();
        let mut params = BTreeMap::new();
        params.insert("p0".into(), json!(1.0));
        for i in 1..64 {
            params.insert(format!("p{i}"), json!(format!("$p{} + 1", i - 1)));
            let mut deps = BTreeSet::new();
            deps.insert(format!("p{i}"));
            graph.register_target(&format!("t{i}"), deps);
        }
        assert!(graph.affected_targets_transitive(&[], &params).is_empty());
        let got = graph.affected_targets_transitive(&["p0".into()], &params);
        assert_eq!(got.len(), 63);
        assert_eq!(got[0], "t1");
        assert_eq!(got[62], "t9");

        // Case-insensitive builtin calls without heap allocation
        assert!((eval_expr_str("MIN(3, MAX(1, ABS(-2))) + SIN(0) + COS(0) + SQRT(4)", &params).unwrap() - 5.0).abs() < 1e-12);
    }

    #[test]
    #[ignore]
    fn bench_affected_targets_transitive_borrowed() {
        let mut graph = ParamGraph::new();
        let mut params = BTreeMap::new();
        params.insert("p0".into(), json!(1.0));
        for i in 1..400 {
            params.insert(format!("p{i}"), json!(format!("$p{} + 1", i - 1)));
            let mut deps = BTreeSet::new();
            deps.insert(format!("p{i}"));
            graph.register_target(&format!("t{i}"), deps);
        }
        let changed = vec!["p0".to_string()];

        let legacy = |g: &ParamGraph, ch: &[String], pm: &BTreeMap<String, Value>| -> Vec<String> {
            let mut rev: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for (p, v) in pm {
                let mut refs = BTreeSet::new();
                collect_param_refs(v, &mut refs);
                for r in refs {
                    rev.entry(r).or_default().insert(p.clone());
                }
            }
            let mut vis = BTreeSet::new();
            let mut q = ch.to_vec();
            while let Some(p) = q.pop() {
                if !vis.insert(p.clone()) { continue; }
                if let Some(ds) = rev.get(&p) {
                    for d in ds {
                        if !vis.contains(d) { q.push(d.clone()); }
                    }
                }
            }
            let mut ts = BTreeSet::new();
            for p in &vis {
                if let Some(s) = g.param_to_targets.get(p) {
                    for t in s { ts.insert(t.clone()); }
                }
            }
            ts.into_iter().collect()
        };

        let mut before_ms = Vec::new();
        let mut after_ms = Vec::new();
        for _ in 0..15 {
            let t0 = std::time::Instant::now();
            let mut a = Vec::new();
            for _ in 0..50 { a = legacy(&graph, &changed, &params); }
            before_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = std::time::Instant::now();
            let mut b = Vec::new();
            for _ in 0..50 { b = graph.affected_targets_transitive(&changed, &params); }
            after_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(a, b);
        }
        before_ms.sort_by(|x, y| x.total_cmp(y));
        after_ms.sort_by(|x, y| x.total_cmp(y));
        println!(
            "REZE_EXPR_TRANSITIVE_BENCH 15r 50x400p: before_med={:.3}ms after_med={:.3}ms speedup={:.2}x",
            before_ms[7],
            after_ms[7],
            before_ms[7] / after_ms[7].max(1e-6)
        );
    }
}
