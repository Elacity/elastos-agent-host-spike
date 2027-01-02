//! A formula as a person reads it. Models write them in TeX, and Home's screen
//! has letters only. Most formulas of a conversation can be said with them:
//! `\frac{a}{b}` is a/b, `x^2` is x². One with a sign that this file does not
//! know stays whole as it was written, so nothing is ever left out in silence.

/// Deeper than any formula that a person reads.
const DEPTH: u8 = 24;

const SIGNS: &[(&str, &str)] = &[
    ("alpha", "α"),
    ("beta", "β"),
    ("gamma", "γ"),
    ("delta", "δ"),
    ("epsilon", "ϵ"),
    ("varepsilon", "ε"),
    ("zeta", "ζ"),
    ("eta", "η"),
    ("theta", "θ"),
    ("vartheta", "ϑ"),
    ("iota", "ι"),
    ("kappa", "κ"),
    ("lambda", "λ"),
    ("mu", "μ"),
    ("nu", "ν"),
    ("xi", "ξ"),
    ("pi", "π"),
    ("rho", "ρ"),
    ("varrho", "ϱ"),
    ("sigma", "σ"),
    ("varsigma", "ς"),
    ("tau", "τ"),
    ("upsilon", "υ"),
    ("phi", "ϕ"),
    ("varphi", "φ"),
    ("chi", "χ"),
    ("psi", "ψ"),
    ("omega", "ω"),
    ("Gamma", "Γ"),
    ("Delta", "Δ"),
    ("Theta", "Θ"),
    ("Lambda", "Λ"),
    ("Xi", "Ξ"),
    ("Pi", "Π"),
    ("Sigma", "Σ"),
    ("Upsilon", "Υ"),
    ("Phi", "Φ"),
    ("Psi", "Ψ"),
    ("Omega", "Ω"),
    ("times", "×"),
    ("cdot", "·"),
    ("div", "÷"),
    ("pm", "±"),
    ("mp", "∓"),
    ("ast", "∗"),
    ("star", "⋆"),
    ("circ", "∘"),
    ("bullet", "•"),
    ("oplus", "⊕"),
    ("otimes", "⊗"),
    ("le", "≤"),
    ("leq", "≤"),
    ("ge", "≥"),
    ("geq", "≥"),
    ("ne", "≠"),
    ("neq", "≠"),
    ("ll", "≪"),
    ("gg", "≫"),
    ("approx", "≈"),
    ("equiv", "≡"),
    ("sim", "∼"),
    ("simeq", "≃"),
    ("cong", "≅"),
    ("propto", "∝"),
    ("infty", "∞"),
    ("partial", "∂"),
    ("nabla", "∇"),
    ("sum", "∑"),
    ("prod", "∏"),
    ("int", "∫"),
    ("iint", "∬"),
    ("iiint", "∭"),
    ("oint", "∮"),
    ("in", "∈"),
    ("notin", "∉"),
    ("ni", "∋"),
    ("subset", "⊂"),
    ("subseteq", "⊆"),
    ("supset", "⊃"),
    ("supseteq", "⊇"),
    ("cup", "∪"),
    ("cap", "∩"),
    ("setminus", "∖"),
    ("emptyset", "∅"),
    ("varnothing", "∅"),
    ("forall", "∀"),
    ("exists", "∃"),
    ("nexists", "∄"),
    ("neg", "¬"),
    ("lnot", "¬"),
    ("land", "∧"),
    ("wedge", "∧"),
    ("lor", "∨"),
    ("vee", "∨"),
    ("to", "→"),
    ("rightarrow", "→"),
    ("longrightarrow", "⟶"),
    ("leftarrow", "←"),
    ("gets", "←"),
    ("leftrightarrow", "↔"),
    ("Rightarrow", "⇒"),
    ("implies", "⟹"),
    ("Leftarrow", "⇐"),
    ("Leftrightarrow", "⇔"),
    ("iff", "⟺"),
    ("mapsto", "↦"),
    ("uparrow", "↑"),
    ("downarrow", "↓"),
    ("ldots", "…"),
    ("dots", "…"),
    ("cdots", "⋯"),
    ("vdots", "⋮"),
    ("ddots", "⋱"),
    ("angle", "∠"),
    ("perp", "⊥"),
    ("parallel", "∥"),
    ("mid", "∣"),
    ("triangle", "△"),
    ("degree", "°"),
    ("prime", "′"),
    ("ell", "ℓ"),
    ("hbar", "ℏ"),
    ("Re", "ℜ"),
    ("Im", "ℑ"),
    ("aleph", "ℵ"),
    ("therefore", "∴"),
    ("because", "∵"),
    ("langle", "⟨"),
    ("rangle", "⟩"),
    ("lfloor", "⌊"),
    ("rfloor", "⌋"),
    ("lceil", "⌈"),
    ("rceil", "⌉"),
    ("vert", "|"),
    ("Vert", "‖"),
    ("backslash", "\\"),
    ("quad", "  "),
    ("qquad", "    "),
    ("lbrace", "{"),
    ("rbrace", "}"),
];

/// Signs that stand between two things, with room around them.
const BETWEEN: &str = "=<>≤≥≠≪≫≈≡∼≃≅∝∈∉⊂⊆⊃⊇→⟶←↔⇒⟹⇐⇔⟺↦×÷±∓·∗⋆∘⊕⊗∪∩∖∧∨∣∥⊥";

const NAMES: &[&str] = &[
    "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh",
    "log", "ln", "lg", "exp", "lim", "max", "min", "sup", "inf", "det", "dim", "ker", "gcd", "arg",
    "deg", "Pr", "mod", "bmod",
];

/// Commands that change the look of what follows and nothing in it.
const LOOKS: &[&str] = &[
    "text",
    "textbf",
    "textit",
    "textrm",
    "mathrm",
    "mathbf",
    "mathit",
    "mathsf",
    "mathtt",
    "mathcal",
    "operatorname",
    "boldsymbol",
    "bm",
    "mbox",
    "displaystyle",
    "textstyle",
    "limits",
    "nolimits",
    "big",
    "Big",
    "bigg",
    "Bigg",
    "bigl",
    "bigr",
    "Bigl",
    "Bigr",
    "left",
    "right",
    "middle",
];

const UP: (&str, &str) = (
    "0123456789+-−=()abcdefghijklmnoprstuvwxyzABDEGHIJKLMNOPRTUVW′βγδθφχ∘*",
    "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂ′ᵝᵞᵟᶿᵠᵡ°*",
);
const DOWN: (&str, &str) = (
    "0123456789+-−=()aehijklmnoprstuvxβγρφχ",
    "₀₁₂₃₄₅₆₇₈₉₊₋₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓᵦᵧᵨᵩᵪ",
);

struct Reader<'a> {
    rest: &'a str,
}

/// The formula in letters, or nothing when a sign of it is not known here.
pub fn readable(tex: &str) -> Option<String> {
    let mut reader = Reader { rest: tex };
    let all = reader.until(None, DEPTH)?;
    let lines: Vec<String> = all
        .split('\n')
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Every letter raised or lowered, or none of them.
fn moved(text: &str, (from, to): (&str, &str)) -> Option<String> {
    let one = |ch: char| {
        let place = from.chars().position(|known| known == ch)?;
        to.chars().nth(place)
    };
    text.chars().filter(|ch| *ch != ' ').map(one).collect()
}

/// In brackets, unless it is one number, name or bracket already.
fn whole(text: &str) -> String {
    let simple = text
        .chars()
        .all(|ch| ch.is_alphanumeric() || ".,′".contains(ch));
    match simple || text.chars().count() == 1 {
        true => text.into(),
        false => format!("({text})"),
    }
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<char> {
        let ch = self.rest.chars().next()?;
        self.rest = &self.rest[ch.len_utf8()..];
        Some(ch)
    }

    /// The name behind a `\`: letters, or one other sign.
    fn command(&mut self) -> Option<&'a str> {
        let letters = self.rest.len()
            - self
                .rest
                .trim_start_matches(|ch: char| ch.is_ascii_alphabetic())
                .len();
        let end = match letters {
            0 => self.rest.chars().next()?.len_utf8(),
            letters => letters,
        };
        let (name, rest) = self.rest.split_at(end);
        // The space that ends a name in TeX is none that a person reads.
        self.rest = match letters {
            0 => rest,
            _ => rest.trim_start(),
        };
        Some(name)
    }

    /// What a command or a raised sign is about: `{…}`, a command, or one sign.
    fn argument(&mut self, depth: u8) -> Option<String> {
        let depth = depth.checked_sub(1)?;
        self.rest = self.rest.trim_start();
        match self.next()? {
            '{' => Some(self.until(Some('}'), depth)?.trim().to_string()),
            '\\' => {
                let before = self.rest;
                let name = self.command()?;
                if SIGNS.iter().any(|(own, _)| *own == name) {
                    // Behind a raised sign a space keeps the next one apart.
                    self.rest = &before[name.len()..];
                }
                self.said(name, depth)
            }
            '}' | '^' | '_' | '&' => None,
            ch => Some(ch.to_string()),
        }
    }

    fn until(&mut self, end: Option<char>, depth: u8) -> Option<String> {
        let mut out = String::new();
        loop {
            let Some(ch) = self.next() else {
                return end.is_none().then_some(out);
            };
            match ch {
                _ if Some(ch) == end => return Some(out),
                '}' => return None,
                '{' => out.push_str(&self.until(Some('}'), depth.checked_sub(1)?)?),
                '^' => {
                    let up = self.argument(depth)?;
                    match moved(&up, UP) {
                        Some(up) => out.push_str(&up),
                        None => out.push_str(&format!("^{}", whole(&up))),
                    }
                }
                '_' => {
                    let down = self.argument(depth)?;
                    match moved(&down, DOWN) {
                        Some(down) => out.push_str(&down),
                        None => out.push_str(&format!("_{}", whole(&down))),
                    }
                }
                '\\' => {
                    let name = self.command()?;
                    let said = self.said(name, depth.checked_sub(1)?)?;
                    put(&mut out, &said);
                }
                ch if ch.is_whitespace() || ch == '&' || ch == '~' => {
                    if !out.is_empty() && !out.ends_with([' ', '\n']) {
                        out.push(' ');
                    }
                }
                '-' => out.push('−'),
                '\'' => out.push('′'),
                ch => put(&mut out, ch.encode_utf8(&mut [0; 4])),
            }
        }
    }

    /// What a command says, with its arguments.
    fn said(&mut self, name: &str, depth: u8) -> Option<String> {
        if let Some((_, sign)) = SIGNS.iter().find(|(own, _)| *own == name) {
            return Some((*sign).into());
        }
        if NAMES.contains(&name) {
            return Some(format!("{} ", name.trim_start_matches('b')));
        }
        if LOOKS.contains(&name) {
            if matches!(name, "left" | "right" | "middle") && self.rest.starts_with('.') {
                // A bracket that nobody is meant to see.
                self.rest = &self.rest[1..];
            }
            if !name.starts_with("text") || name == "textstyle" {
                return Some(String::new());
            }
            // Words, with the spaces they have.
            let inside = self.rest.trim_start().strip_prefix('{')?;
            let end = inside.find(['}', '{', '\\'])?;
            self.rest = inside[end..].strip_prefix('}')?;
            return Some(inside[..end].into());
        }
        Some(match name {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let (above, below) = (self.argument(depth)?, self.argument(depth)?);
                format!("{}/{}", whole(&above), whole(&below))
            }
            "binom" => {
                let (of, some) = (self.argument(depth)?, self.argument(depth)?);
                format!("C({of}, {some})")
            }
            "sqrt" => {
                let mut degree = "";
                if let Some(inside) = self.rest.strip_prefix('[') {
                    let end = inside.find(']')?;
                    (degree, self.rest) = (&inside[..end], &inside[end + 1..]);
                }
                let root = match degree.trim() {
                    "" | "2" => "√".to_string(),
                    "3" => "∛".into(),
                    "4" => "∜".into(),
                    other => format!("{}√", moved(other, UP)?),
                };
                format!("{root}{}", whole(&self.argument(depth)?))
            }
            "mathbb" => {
                let sets = [
                    ("R", "ℝ"),
                    ("N", "ℕ"),
                    ("Z", "ℤ"),
                    ("Q", "ℚ"),
                    ("C", "ℂ"),
                    ("P", "ℙ"),
                    ("E", "𝔼"),
                ];
                let own = self.argument(depth)?;
                let set = sets.iter().find(|(name, _)| *name == own)?;
                set.1.into()
            }
            "hat" | "bar" | "vec" | "dot" | "ddot" | "tilde" | "overline" => {
                let mark = match name {
                    "hat" => '\u{302}',
                    "vec" => '\u{20d7}',
                    "dot" => '\u{307}',
                    "ddot" => '\u{308}',
                    "tilde" => '\u{303}',
                    _ => '\u{304}',
                };
                let below = self.argument(depth)?;
                // A mark stands above one letter only.
                (below.chars().count() == 1).then(|| format!("{below}{mark}"))?
            }
            "begin" => {
                let kind = self.argument(depth)?;
                let known = [
                    "aligned",
                    "align",
                    "align∗",
                    "align*",
                    "gathered",
                    "equation",
                    "equation*",
                    "cases",
                    "split",
                ];
                known.contains(&kind.as_str()).then(String::new)?
            }
            "end" => {
                self.argument(depth)?;
                String::new()
            }
            "\\" | "newline" => "\n".into(),
            "," | ";" | ":" | " " | "thinspace" => " ".into(),
            "!" => String::new(),
            "{" | "}" | "%" | "$" | "&" | "_" | "#" => name.into(),
            "|" => "‖".into(),
            _ => return None,
        })
    }
}

/// Puts a sign behind the others, with room around one that stands between two
/// things.
fn put(out: &mut String, sign: &str) {
    let between = sign
        .chars()
        .next()
        .filter(|ch| BETWEEN.contains(*ch) && sign.chars().count() == 1);
    let open = out.is_empty() || out.ends_with([' ', '\n', '(', '{', '[']);
    match between {
        Some(_) if !open => out.push_str(&format!(" {sign} ")),
        Some(_) => out.push_str(&format!("{sign} ")),
        None if sign == " " && open => {}
        None => out.push_str(sign),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_formula_of_a_conversation_is_read_as_letters() {
        for (tex, said) in [
            ("x^2 + y^2 = z^2", "x² + y² = z²"),
            ("a_1*b*c", "a₁*b*c"),
            ("E=mc^{2}", "E = mc²"),
            (r"\frac{a}{b}", "a/b"),
            (r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}", "(−b ± √(b²−4ac))/2a"),
            (
                r"\sum_{i=1}^{n} i = \frac{n(n+1)}{2}",
                "∑ᵢ₌₁ⁿ i = (n(n+1))/2",
            ),
            (r"\alpha \le \beta", "α ≤ β"),
            (r"\mathbb{R}^n \to \mathbb{R}", "ℝⁿ → ℝ"),
            (
                r"\text{speed} = \frac{\text{way}}{\text{time}}",
                "speed = way/time",
            ),
            (r"\int_0^\infty e^{-x^2}\,dx", "∫₀^∞ e^(−x²) dx"),
            (r"\left( \frac{1}{2} \right)", "( 1/2 )"),
            (r"\sin \theta", "sin θ"),
            (r"A = \pi r^2", "A = πr²"),
            (r"a \cdot b\cdot c", "a · b · c"),
            (r"\forall x \in M", "∀x ∈ M"),
            (r"\vec{v}", "v\u{20d7}"),
            (r"\sqrt[3]{8} = 2", "∛8 = 2"),
            (r"50\%", "50%"),
            (
                r"\begin{aligned} a &= b \\ c &= d \end{aligned}",
                "a = b\nc = d",
            ),
        ] {
            assert_eq!(readable(tex).as_deref(), Some(said), "{tex}");
        }
    }

    /// Something that is not known stays whole, as it was written.
    #[test]
    fn nothing_is_left_out_of_a_formula() {
        for tex in [
            "",
            " ",
            r"\unknown{x}",
            "a}",
            "{a",
            "x^",
            r"\frac{a}",
            r"\begin{pmatrix} a \end{pmatrix}",
            r"\text{a {b}}",
            r"\hat{abc}",
            r"\",
            r"\mathbb{X}",
            "x__1",
        ] {
            assert_eq!(readable(tex), None, "{tex}");
        }
        assert_eq!(readable(&"{".repeat(100_000)), None);
        assert_eq!(readable(&r"\frac".repeat(100_000)), None);
        assert_eq!(UP.0.chars().count(), UP.1.chars().count());
        assert_eq!(DOWN.0.chars().count(), DOWN.1.chars().count());
    }
}
