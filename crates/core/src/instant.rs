//! Instant answers (M6 plan step 2): a calculator and unit conversions,
//! worked out here with no outside call. None when the query is neither.

/// What the card shows: the question as understood, and the answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub question: String,
    pub answer: String,
}

/// `decimal_comma`: the region writes `1,5` for one and a half.
pub fn answer(query: &str, decimal_comma: bool) -> Option<Answer> {
    let q = query.trim().trim_end_matches(['=', '?']).trim();
    if q.is_empty() || q.len() > 200 {
        return None;
    }
    convert(q, decimal_comma).or_else(|| calculate(q, decimal_comma))
}

/// Regions whose language writes a decimal comma.
pub fn decimal_comma(lang: &str) -> bool {
    matches!(lang, "nl" | "de" | "fr" | "es" | "it" | "pt" | "da" | "fi" | "no" | "sv" | "pl")
}

// ---------- numbers ----------

/// At most 10 significant digits, no trailing zeros; exponent form outside
/// a sensible range.
pub fn format_number(x: f64, decimal_comma: bool) -> String {
    if x == 0.0 {
        return "0".into();
    }
    let a = x.abs();
    let s = if !(1e-6..1e15).contains(&a) {
        let s = format!("{x:.6e}");
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let m = m.trim_end_matches('0').trim_end_matches('.');
        format!("{m}e{e}")
    } else {
        let digits = (10 - (a.log10().floor() as i32) - 1).clamp(0, 12) as usize;
        let s = format!("{x:.digits$}");
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
    };
    if decimal_comma { s.replace('.', ",") } else { s }
}

/// A plain number as people type it.
fn number(s: &str, decimal_comma: bool) -> Option<f64> {
    let t = if decimal_comma { s.replace(',', ".") } else { s.to_string() };
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit() || b == b'.') || t.matches('.').count() > 1 {
        return None;
    }
    t.parse().ok()
}

// ---------- calculator ----------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Op(char),
    LParen,
    RParen,
    Ident(String),
}

fn lex(s: &str, decimal_comma: bool) -> Option<Vec<Tok>> {
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || c == '.' || (decimal_comma && c == ',') {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.' || (decimal_comma && cs[i] == ',')) {
                i += 1;
            }
            let raw: String = cs[start..i].iter().collect();
            out.push(Tok::Num(number(&raw, decimal_comma)?));
        } else if c == ',' {
            // Thousands separator outside decimal-comma regions: `1,000`.
            let next3 = cs.get(i + 1..i + 4)?;
            let after = cs.get(i + 4);
            if !next3.iter().all(char::is_ascii_digit) || after.is_some_and(char::is_ascii_digit) {
                return None;
            }
            match out.last_mut() {
                Some(Tok::Num(n)) => {
                    let tail: String = next3.iter().collect();
                    *n = *n * 1000.0 + tail.parse::<f64>().ok()?;
                    i += 4;
                }
                _ => return None,
            }
        } else if "+-*/^%×÷".contains(c) {
            out.push(Tok::Op(match c {
                '×' => '*',
                '÷' => '/',
                o => o,
            }));
            i += 1;
        } else if c == 'x'
            && matches!(out.last(), Some(Tok::Num(_)) | Some(Tok::RParen))
            && cs.get(i + 1).is_some_and(|n| n.is_whitespace() || n.is_ascii_digit())
        {
            out.push(Tok::Op('*'));
            i += 1;
        } else if c == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if c == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if c.is_ascii_alphabetic() || c == 'π' {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_alphabetic() || cs[i] == 'π') {
                i += 1;
            }
            out.push(Tok::Ident(cs[start..i].iter().collect::<String>().to_ascii_lowercase()));
        } else {
            return None;
        }
    }
    Some(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: u32,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    // expr := term (('+'|'-') term)*
    fn expr(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let mut v = self.term()?;
        while let Some(Tok::Op(o @ ('+' | '-'))) = self.peek().cloned() {
            self.pos += 1;
            let r = self.term()?;
            v = if o == '+' { v + r } else { v - r };
        }
        self.depth -= 1;
        Some(v)
    }

    // term := unary (('*'|'/'|'%') unary | implicit unary)*
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Op(o @ ('*' | '/' | '%'))) => {
                    self.pos += 1;
                    let r = self.unary()?;
                    v = match o {
                        '*' => v * r,
                        '/' if r == 0.0 => return None,
                        '/' => v / r,
                        _ if r == 0.0 => return None,
                        _ => v % r,
                    };
                }
                // `2pi`, `3(4+1)`, `2 sqrt 9`.
                Some(Tok::LParen) | Some(Tok::Ident(_)) => v *= self.unary()?,
                _ => return Some(v),
            }
        }
    }

    // unary := '-' unary | power
    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.pos += 1;
                Some(-self.unary()?)
            }
            Some(Tok::Op('+')) => {
                self.pos += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }

    // power := atom ('^' unary)?   (right-associative; -2^2 = -4)
    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.pos += 1;
            let e = self.unary()?;
            return Some(base.powf(e));
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<f64> {
        match self.next()? {
            Tok::Num(n) => Some(n),
            Tok::LParen => {
                let v = self.expr()?;
                (self.next()? == Tok::RParen).then_some(v)
            }
            Tok::Ident(name) => match name.as_str() {
                "pi" | "π" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                f => {
                    let arg = self.power()?;
                    Some(match f {
                        "sqrt" if arg >= 0.0 => arg.sqrt(),
                        "sin" => arg.sin(),
                        "cos" => arg.cos(),
                        "tan" => arg.tan(),
                        "ln" if arg > 0.0 => arg.ln(),
                        "log" if arg > 0.0 => arg.log10(),
                        "abs" => arg.abs(),
                        _ => return None,
                    })
                }
            },
            _ => None,
        }
    }
}

fn calculate(q: &str, decimal_comma: bool) -> Option<Answer> {
    // "20% of 150"
    let lower = q.to_ascii_lowercase();
    if let Some((pct, of)) = lower.split_once("% of ").or_else(|| lower.split_once("% van ")) {
        let p = number(pct.trim(), decimal_comma)?;
        let v = eval(of.trim(), decimal_comma)?;
        let r = p / 100.0 * v;
        return r.is_finite().then(|| Answer { question: q.to_string(), answer: format_number(r, decimal_comma) });
    }
    let toks = lex(q, decimal_comma)?;
    // A bare number, word or date is not a sum: it needs an operator or a
    // function, and at least one number.
    let has_num = toks.iter().any(|t| matches!(t, Tok::Num(_)));
    let has_op = toks.iter().any(|t| matches!(t, Tok::Op(_)))
        || toks.iter().any(
            |t| matches!(t, Tok::Ident(f) if ["sqrt", "sin", "cos", "tan", "ln", "log", "abs"].contains(&f.as_str())),
        );
    // `2pi`, `3(1+1)`: a number straight before a name or a bracket.
    let implicit = toks.windows(2).any(|w| matches!(w, [Tok::Num(_), Tok::Ident(_) | Tok::LParen]));
    if !has_num || !(has_op || implicit) {
        return None;
    }
    let v = run(toks)?;
    Some(Answer { question: q.to_string(), answer: format_number(v, decimal_comma) })
}

fn eval(s: &str, decimal_comma: bool) -> Option<f64> {
    run(lex(s, decimal_comma)?)
}

fn run(toks: Vec<Tok>) -> Option<f64> {
    let mut p = Parser { toks, pos: 0, depth: 0 };
    let v = p.expr()?;
    (p.pos == p.toks.len() && v.is_finite()).then_some(v)
}

// ---------- units ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dim {
    Length,
    Mass,
    Temp,
    Volume,
    Area,
    Speed,
    Data,
    Time,
}

/// (names, display name, dimension, factor to the base unit). Names are
/// matched case-insensitively except where the case carries meaning (data).
const UNITS: &[(&[&str], &str, Dim, f64)] = &[
    (&["mm", "millimeter", "millimeters", "millimetre", "millimetres"], "mm", Dim::Length, 0.001),
    (&["cm", "centimeter", "centimeters", "centimetre", "centimetres"], "cm", Dim::Length, 0.01),
    (&["m", "meter", "meters", "metre", "metres"], "m", Dim::Length, 1.0),
    (&["km", "kilometer", "kilometers", "kilometre", "kilometres"], "km", Dim::Length, 1000.0),
    (&["in", "inch", "inches", "\""], "in", Dim::Length, 0.0254),
    (&["ft", "foot", "feet", "voet"], "ft", Dim::Length, 0.3048),
    (&["yd", "yard", "yards"], "yd", Dim::Length, 0.9144),
    (&["mi", "mile", "miles", "mijl", "mijlen"], "mi", Dim::Length, 1609.344),
    (&["nmi"], "nmi", Dim::Length, 1852.0),
    (&["mg", "milligram", "milligrams"], "mg", Dim::Mass, 1e-6),
    (&["g", "gram", "grams", "gramme", "grammes"], "g", Dim::Mass, 0.001),
    (&["kg", "kilogram", "kilograms", "kilo", "kilos"], "kg", Dim::Mass, 1.0),
    (&["t", "tonne", "tonnes", "ton"], "t", Dim::Mass, 1000.0),
    (&["oz", "ounce", "ounces"], "oz", Dim::Mass, 0.028_349_523_125),
    (&["lb", "lbs", "pound", "pounds"], "lb", Dim::Mass, 0.453_592_37),
    (&["st", "stone", "stones"], "st", Dim::Mass, 6.350_293_18),
    (&["c", "°c", "celsius"], "°C", Dim::Temp, 0.0),
    (&["f", "°f", "fahrenheit"], "°F", Dim::Temp, 0.0),
    (&["k", "kelvin"], "K", Dim::Temp, 0.0),
    (&["ml", "milliliter", "milliliters", "millilitre", "millilitres"], "ml", Dim::Volume, 0.001),
    (&["cl", "centiliter", "centiliters"], "cl", Dim::Volume, 0.01),
    (&["dl", "deciliter", "deciliters"], "dl", Dim::Volume, 0.1),
    (&["l", "liter", "liters", "litre", "litres"], "l", Dim::Volume, 1.0),
    (&["m3"], "m³", Dim::Volume, 1000.0),
    (&["tsp", "teaspoon", "teaspoons"], "tsp", Dim::Volume, 0.004_928_921_593_75),
    (&["tbsp", "tablespoon", "tablespoons"], "tbsp", Dim::Volume, 0.014_786_764_781_25),
    (&["floz"], "fl oz", Dim::Volume, 0.029_573_529_562_5),
    (&["cup", "cups"], "cup", Dim::Volume, 0.236_588_236_5),
    (&["pt", "pint", "pints"], "pt", Dim::Volume, 0.473_176_473),
    (&["qt", "quart", "quarts"], "qt", Dim::Volume, 0.946_352_946),
    (&["gal", "gallon", "gallons"], "gal", Dim::Volume, 3.785_411_784),
    (&["cm2"], "cm²", Dim::Area, 1e-4),
    (&["m2"], "m²", Dim::Area, 1.0),
    (&["km2"], "km²", Dim::Area, 1e6),
    (&["ha", "hectare", "hectares"], "ha", Dim::Area, 1e4),
    (&["acre", "acres"], "acre", Dim::Area, 4_046.856_422_4),
    (&["ft2", "sqft"], "ft²", Dim::Area, 0.092_903_04),
    (&["mi2"], "mi²", Dim::Area, 2_589_988.110_336),
    (&["m/s", "mps"], "m/s", Dim::Speed, 1.0),
    (&["km/h", "kmh", "kph"], "km/h", Dim::Speed, 1.0 / 3.6),
    (&["mph"], "mph", Dim::Speed, 0.447_04),
    (&["kn", "knot", "knots"], "kn", Dim::Speed, 0.514_444_444_444),
    (&["ft/s"], "ft/s", Dim::Speed, 0.3048),
    (&["ms", "millisecond", "milliseconds"], "ms", Dim::Time, 0.001),
    (&["s", "sec", "second", "seconds", "seconde", "seconden"], "s", Dim::Time, 1.0),
    (&["min", "minute", "minutes", "minuut", "minuten"], "min", Dim::Time, 60.0),
    (&["h", "hr", "hour", "hours", "uur"], "h", Dim::Time, 3600.0),
    (&["d", "day", "days", "dag", "dagen"], "days", Dim::Time, 86_400.0),
    (&["wk", "week", "weeks", "weken"], "weeks", Dim::Time, 604_800.0),
    (&["yr", "year", "years", "jaar"], "years", Dim::Time, 31_557_600.0),
];

/// Data units: case matters (`Mb` megabit, `MB` megabyte); a lowercase
/// byte unit (`gb`) is read as bytes, as people mean it.
const DATA: &[(&[&str], &str, f64)] = &[
    (&["bit", "bits"], "bit", 1.0),
    (&["kbit", "Kbit"], "kbit", 1e3),
    (&["Mbit", "Mb", "mbit"], "Mbit", 1e6),
    (&["Gbit", "Gb", "gbit"], "Gbit", 1e9),
    (&["B", "byte", "bytes"], "B", 8.0),
    (&["kB", "KB", "kb"], "kB", 8e3),
    (&["MB", "mb"], "MB", 8e6),
    (&["GB", "gb"], "GB", 8e9),
    (&["TB", "tb"], "TB", 8e12),
    (&["KiB", "kib"], "KiB", 8.0 * 1024.0),
    (&["MiB", "mib"], "MiB", 8.0 * 1_048_576.0),
    (&["GiB", "gib"], "GiB", 8.0 * 1_073_741_824.0),
    (&["TiB", "tib"], "TiB", 8.0 * 1_099_511_627_776.0),
];

#[derive(Debug, Clone, Copy)]
struct Unit {
    name: &'static str,
    dim: Dim,
    factor: f64,
}

fn unit(s: &str) -> Option<Unit> {
    if let Some((_, n, f)) = DATA.iter().find(|(names, _, _)| names.contains(&s)) {
        return Some(Unit { name: n, dim: Dim::Data, factor: *f });
    }
    let l = s.to_lowercase();
    let l = l.trim_end_matches('.');
    UNITS.iter().find(|(names, _, _, _)| names.contains(&l)).map(|(_, n, d, f)| Unit { name: n, dim: *d, factor: *f })
}

fn to_kelvin(v: f64, u: &str) -> f64 {
    match u {
        "°C" => v + 273.15,
        "°F" => (v - 32.0) * 5.0 / 9.0 + 273.15,
        _ => v,
    }
}

fn from_kelvin(k: f64, u: &str) -> f64 {
    match u {
        "°C" => k - 273.15,
        "°F" => (k - 273.15) * 9.0 / 5.0 + 32.0,
        _ => k,
    }
}

const CONNECTORS: &[&str] = &["in", "to", "into", "as", "naar", "="];

/// "10 km in miles", "72f to c", "5 ft in cm", "km to mi" (one of them).
fn convert(q: &str, decimal_comma: bool) -> Option<Answer> {
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.len() < 3 || words.len() > 5 {
        return None;
    }
    // Every split at a connector word; the left side is "<number> <unit>",
    // "<number><unit>" or "<unit>", the right side one unit.
    for i in 1..words.len() - 1 {
        if !CONNECTORS.contains(&words[i].to_ascii_lowercase().as_str()) {
            continue;
        }
        let right = words[i + 1..].join("");
        let Some(to) = unit(&right) else { continue };
        let Some((value, from)) = quantity(&words[..i], decimal_comma) else { continue };
        if from.dim != to.dim {
            continue;
        }
        let result = if from.dim == Dim::Temp {
            from_kelvin(to_kelvin(value, from.name), to.name)
        } else {
            value * from.factor / to.factor
        };
        if !result.is_finite() {
            return None;
        }
        return Some(Answer {
            question: format!("{} {} in {}", format_number(value, decimal_comma), from.name, to.name),
            answer: format!("{} {}", format_number(result, decimal_comma), to.name),
        });
    }
    None
}

fn quantity(words: &[&str], decimal_comma: bool) -> Option<(f64, Unit)> {
    match words {
        [n, u] => Some((signed(n, decimal_comma)?, unit(u)?)),
        [one] => {
            if let Some(u) = unit(one) {
                return Some((1.0, u));
            }
            let split = one.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',' || c == '-'))?;
            let (n, u) = one.split_at(split);
            Some((signed(n, decimal_comma)?, unit(u)?))
        }
        _ => None,
    }
}

fn signed(s: &str, decimal_comma: bool) -> Option<f64> {
    match s.strip_prefix('-') {
        Some(rest) => number(rest, decimal_comma).map(|n| -n),
        None => number(s, decimal_comma),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(q: &str) -> Option<String> {
        answer(q, false).map(|a| a.answer)
    }

    #[test]
    fn calculator_precedence_and_functions() {
        let table = [
            ("1+2*3", "7"),
            ("(1+2)*3", "9"),
            ("2^3^2", "512"),
            ("-2^2", "-4"),
            ("10 / 4", "2.5"),
            ("10 % 4", "2"),
            ("7 x 6", "42"),
            ("2pi", "6.283185307"),
            ("sqrt 16 + 1", "5"),
            ("sqrt(2)", "1.414213562"),
            ("log 1000", "3"),
            ("1,000 + 1", "1001"),
            ("3 × 4 ÷ 2 =", "6"),
            ("20% of 150", "30"),
            ("0.1+0.2", "0.3"),
            ("2^200", "1.606938e60"),
            ("1/3", "0.3333333333"),
        ];
        for (q, want) in table {
            assert_eq!(calc(q).as_deref(), Some(want), "{q}");
        }
    }

    #[test]
    fn not_a_sum_gives_nothing() {
        for q in [
            "2024",
            "rust",
            "pi",
            "1/0",
            "5 % 0",
            "sqrt(-1)",
            "(1+2",
            "1++",
            "1,5 + 1",
            "e",
            "ipv4 192.168.1.1",
            "2^99999",
            "the 1975 album",
            "log",
        ] {
            assert_eq!(calc(q), None, "{q}");
        }
    }

    #[test]
    fn decimal_comma_regions() {
        assert_eq!(answer("1,5 + 1", true).unwrap().answer, "2,5");
        assert_eq!(answer("10 / 4", true).unwrap().answer, "2,5");
        assert_eq!(answer("2,5 km in m", true).unwrap().answer, "2500 m");
    }

    #[test]
    fn unit_conversions() {
        let conv = |q: &str| answer(q, false).map(|a| a.answer);
        let table = [
            ("10 km in miles", "6.213711922 mi"),
            ("5 ft to cm", "152.4 cm"),
            ("72f in c", "22.22222222 °C"),
            ("100 c to f", "212 °F"),
            ("0 k in c", "-273.15 °C"),
            ("-40 c in f", "-40 °F"),
            ("2 GiB in MB", "2147.483648 MB"),
            ("100 Mbit in MB", "12.5 MB"),
            ("1 gb to mb", "1000 MB"),
            ("km to mi", "0.6213711922 mi"),
            ("3 cups in ml", "709.7647095 ml"),
            ("1 ha in m2", "10000 m²"),
            ("100 km/h in mph", "62.13711922 mph"),
            ("90 minuten naar uur", "1.5 h"),
            ("10 in in cm", "25.4 cm"),
            ("1 lb in g", "453.59237 g"),
        ];
        for (q, want) in table {
            assert_eq!(conv(q).as_deref(), Some(want), "{q}");
        }
        assert_eq!(answer("10 km in miles", false).unwrap().question, "10 km in mi");
        for q in ["10 km in kg", "flights to rome", "how to cook rice", "5 in the morning", "convert this"] {
            assert_eq!(conv(q), None, "{q}");
        }
    }

    #[test]
    fn numbers_format_compactly() {
        assert_eq!(format_number(1234567.0, false), "1234567");
        assert_eq!(format_number(0.000123, false), "0.000123");
        assert_eq!(format_number(1e20, false), "1e20");
        assert_eq!(format_number(-2.5, true), "-2,5");
    }
}
