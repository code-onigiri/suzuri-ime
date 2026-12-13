//! Meltype-style seamless English/Japanese bilingual conversion for Shift (`▽`) mode.
//!
//! When the user enters Shift/StickyShift conversion (`▽`) and types ASCII letters:
//! - Both the incremental hiragana reading AND the raw ASCII text are preserved.
//! - If romaji conversion leaves unconsumed/invalid Japanese consonants (e.g. `google` -> `ごおgれ`,
//!   `rust` -> `るst`, `docker` -> `どcけr`, `github` -> `ぎthうb`, `apple` -> `あppれ`),
//!   we recognize it as English immediately and rank canonical English / tech forms #1!
//! - If BOTH valid Japanese kana AND an English word exist (e.g. `code` vs `こで`, `note` vs `のて`,
//!   `name` vs `なめ`, `mode` vs `もで`, `make` vs `まけ`, `sushi` vs `すし`), we fuse both candidate
//!   pools using `suzuri-skk`'s dictionary, corpus N-gram/collocation/semantic scores, and user history!

use suzuri_skk::{
    Candidate, CandidateKind, CandidateSource, CollocTable, RankedCandidate, SuzuriSkkEngine,
};

/// Returns true if `raw_ascii` cannot be cleanly converted into Japanese hiragana/kana
/// (e.g. `rust`, `google`, `github`, `docker`, `apple`, `python`, `typescript`).
pub fn is_romaji_broken(kana: &str, pending_romaji: &str) -> bool {
    if !pending_romaji.is_empty() && pending_romaji != "n" {
        return true;
    }
    // Any ASCII letter left inside `kana` means romaji couldn't consume it cleanly
    kana.chars().any(|c| c.is_ascii_alphabetic())
}

/// Returns true if `raw_ascii` looks like a plausible English / tech token.
pub fn looks_like_english(raw: &str) -> bool {
    if raw.len() < 2 || raw.len() > 32 {
        return false;
    }
    raw.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '#' | '/'))
        && raw.chars().any(|c| c.is_ascii_alphabetic())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BilingualCasePolicy {
    /// Respect typed initial case (`Shift+H` -> `Hello`, `;h` -> `hello`).
    #[default]
    PreserveTyped,
    /// Prefer lowercase (`hello`) first for non-canonical words.
    PreferLower,
    /// Prefer capitalized (`Hello`) first for non-canonical words.
    PreferCapitalized,
}

/// Build raw `Candidate` structs (`CandidateSource::EnglishDict`) for unified `SZSK0009` (`v10`)
/// bilingual neural reranking!
///
/// Uses `engine.dict.english` (50,295-word lexicon + canonical tech/brand + SymSpell 1-edit typo correction)
/// when loaded, and falls back gracefully to the built-in `CANONICAL_TECH` / `COMMON_ENGLISH` tables.
pub fn build_bilingual_english_candidates(
    engine: &SuzuriSkkEngine,
    raw_ascii: &str,
    romaji_broken: bool,
    explicit_camelcase: bool,
    case_policy: BilingualCasePolicy,
    include_fallback_english: bool,
    enable_typo: bool,
) -> Vec<Candidate> {
    if !looks_like_english(raw_ascii) {
        return Vec::new();
    }
    let started_upper = match case_policy {
        BilingualCasePolicy::PreserveTyped => raw_ascii
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase()),
        BilingualCasePolicy::PreferLower => false,
        BilingualCasePolicy::PreferCapitalized => true,
    };

    if !engine.dict.english.is_empty() {
        let mut out = engine.dict.english.generate_candidates(
            raw_ascii,
            romaji_broken,
            explicit_camelcase,
            started_upper,
            include_fallback_english,
            enable_typo,
        );
        // Also merge any SKK ASCII abbrev entries not yet present
        let lower = raw_ascii.to_ascii_lowercase();
        let kind = if romaji_broken {
            CandidateKind::EnglishBroken
        } else {
            CandidateKind::EnglishAmbig
        };
        for c in engine.dict.generate_candidates(&lower, None, false, 6) {
            if c.source != CandidateSource::Fallback
                && c.surface.chars().any(|ch| ch.is_ascii_alphabetic())
                && !out.iter().any(|x| x.surface == c.surface)
            {
                out.push(Candidate {
                    stem: c.surface.clone(),
                    surface: c.surface,
                    okuri: None,
                    reading: lower.clone(),
                    annotation: Some("[英/辞書]".to_string()),
                    dict_prior: (0.65 + 0.25 * c.dict_prior).clamp(0.2, 0.95),
                    freq_prior: c.freq_prior,
                    is_explicit_okuri: false,
                    source: CandidateSource::EnglishDict,
                    kind,
                });
            }
        }
        return out;
    }

    // Fallback when `english_v1.tsv` is not loaded (e.g. minimal unit tests)
    let lower = raw_ascii.to_ascii_lowercase();
    let title_str = capitalize_first(&lower);
    let upper_str = lower.to_ascii_uppercase();
    let kind = if romaji_broken {
        CandidateKind::EnglishBroken
    } else {
        CandidateKind::EnglishAmbig
    };
    let mut out: Vec<Candidate> = Vec::new();
    let mut push = |surf: String, ann: &str, prior: f32| {
        if out.iter().any(|c| c.surface == surf) {
            return;
        }
        out.push(Candidate {
            stem: surf.clone(),
            surface: surf,
            okuri: None,
            reading: lower.clone(),
            annotation: Some(ann.to_string()),
            dict_prior: prior.clamp(0.05, 1.0),
            freq_prior: prior.clamp(0.0, 1.0),
            is_explicit_okuri: false,
            source: CandidateSource::EnglishDict,
            kind,
        });
    };
    if let Ok(idx) = CANONICAL_TECH.binary_search_by_key(&lower.as_str(), |&(k, _)| k) {
        push(CANONICAL_TECH[idx].1.to_string(), "[英/技術]", 0.95);
    }
    if COMMON_ENGLISH.binary_search(&lower.as_str()).is_ok() {
        let (p1, p2) = if started_upper {
            (title_str.clone(), lower.clone())
        } else {
            (lower.clone(), title_str.clone())
        };
        push(p1, "[英語]", 0.80);
        push(p2, "[英語]", 0.72);
    }
    if explicit_camelcase {
        push(raw_ascii.to_string(), "[英字]", 0.94);
    }
    if romaji_broken {
        let (p1, p2) = if started_upper {
            (title_str, lower.clone())
        } else {
            (lower.clone(), title_str)
        };
        push(p1, "[英字]", 0.45);
        push(p2, "[英字]", 0.35);
        if lower.len() <= 4 {
            push(upper_str, "[英大文字]", 0.30);
        }
    } else if include_fallback_english && lower.len() >= 3 {
        let (p1, p2) = if started_upper {
            (title_str, lower.clone())
        } else {
            (lower.clone(), title_str)
        };
        push(p1, "[英字]", 0.12);
        push(p2, "[英字]", 0.08);
    }
    out
}

/// Frequency-ranked English prefix completions for `Tab` dynamic completion in `▽` mode.
pub fn english_prefix_completions(
    engine: &SuzuriSkkEngine,
    raw_ascii: &str,
    case_policy: BilingualCasePolicy,
    max_results: usize,
) -> Vec<(String, String)> {
    if raw_ascii.len() < 2
        || raw_ascii.len() > 24
        || !raw_ascii.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Vec::new();
    }
    let lower = raw_ascii.to_ascii_lowercase();
    let started_upper = match case_policy {
        BilingualCasePolicy::PreserveTyped => raw_ascii
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase()),
        BilingualCasePolicy::PreferLower => false,
        BilingualCasePolicy::PreferCapitalized => true,
    };

    if !engine.dict.english.is_empty() {
        return engine
            .dict
            .english
            .prefix_completions(&lower, max_results, true)
            .into_iter()
            .map(|e| {
                let surf = if e.is_canonical {
                    e.canonical.clone()
                } else if started_upper {
                    capitalize_first(&e.key)
                } else {
                    e.key.clone()
                };
                (surf.clone(), surf)
            })
            .collect();
    }

    // Fallback prefix scan over built-in tables when `english_v1.tsv` isn't loaded
    let mut out = Vec::new();
    let start = CANONICAL_TECH.partition_point(|&(k, _)| k < lower.as_str());
    for &(k, canon) in &CANONICAL_TECH[start..] {
        if !k.starts_with(&lower) {
            break;
        }
        if k != lower {
            out.push((canon.to_string(), canon.to_string()));
            if out.len() >= max_results {
                return out;
            }
        }
    }
    let cstart = COMMON_ENGLISH.partition_point(|&k| k < lower.as_str());
    for &k in &COMMON_ENGLISH[cstart..] {
        if !k.starts_with(&lower) {
            break;
        }
        if k != lower {
            let s = if started_upper {
                capitalize_first(k)
            } else {
                k.to_string()
            };
            if !out.iter().any(|(x, _)| x.eq_ignore_ascii_case(&s)) {
                out.push((s.clone(), s));
                if out.len() >= max_results {
                    break;
                }
            }
        }
    }
    out
}

/// Generate and score Meltype-style English/tech candidates for `raw_ascii` in `▽` mode.
/// (Used as backwards-compatible scoring path when `engine.model` is absent or pre-v10.)
///
/// `explicit_camelcase`: true if the user explicitly typed uppercase mid-word (e.g. `TypeScript`, `GitHub`).
pub fn generate_bilingual_english_candidates(
    engine: &SuzuriSkkEngine,
    left_context: &str,
    raw_ascii: &str,
    romaji_broken: bool,
    explicit_camelcase: bool,
    case_policy: BilingualCasePolicy,
    include_fallback_english: bool,
) -> Vec<RankedCandidate> {
    if !looks_like_english(raw_ascii) {
        return Vec::new();
    }

    let lower = raw_ascii.to_ascii_lowercase();
    let title_str = capitalize_first(&lower);
    let upper_str = lower.to_ascii_uppercase();
    let started_upper = match case_policy {
        BilingualCasePolicy::PreserveTyped => raw_ascii
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase()),
        BilingualCasePolicy::PreferLower => false,
        BilingualCasePolicy::PreferCapitalized => true,
    };
    let mut forms: Vec<(String, &'static str, f32)> = Vec::new();

    // 0. 50,000-word EnglishLexicon + SymSpell 1-edit typo correction (if loaded)
    let mut lex_exact_hit = false;
    if !engine.dict.english.is_empty() {
        let lex_cands = engine.dict.english.generate_candidates(
            raw_ascii,
            romaji_broken,
            explicit_camelcase,
            started_upper,
            false,
            true,
        );
        if engine.dict.english.exact(&lower).is_some() {
            lex_exact_hit = true;
        }
        for c in lex_cands {
            if !forms.iter().any(|(s, _, _)| s == &c.surface) {
                let ann: &'static str = match c.annotation.as_deref() {
                    Some("[英/技術]") => "[英/技術]",
                    Some("[英/補正]") => "[英/補正]",
                    Some("[英語]") => "[英語]",
                    Some("[英大文字]") => "[英大文字]",
                    _ => "[英字]",
                };
                let prior = 1.6 + 2.4 * c.dict_prior;
                forms.push((c.surface, ann, prior));
            }
        }
    }

    // 1. Canonical tech / brand casing (sorted binary search)
    let has_canonical = CANONICAL_TECH
        .binary_search_by_key(&lower.as_str(), |&(k, _)| k)
        .ok();
    if let Some(idx) = has_canonical {
        let canon = CANONICAL_TECH[idx].1;
        forms.push((canon.to_string(), "[英/技術]", 3.9));
    }

    // 2. SKK dictionary ASCII / abbrev entries (e.g. `rust`, `ai`, `nisa`, `github`, `nixos`)
    let abbrev_cands = engine.dict.generate_candidates(&lower, None, false, 8);
    let mut had_abbrev_hit = false;
    for c in abbrev_cands {
        if c.source != CandidateSource::Fallback
            && c.surface.chars().any(|ch| ch.is_ascii_alphabetic())
        {
            had_abbrev_hit = true;
            if !forms.iter().any(|(s, _, _)| s == &c.surface) {
                let prior = 2.6 + 0.8 * c.dict_prior;
                forms.push((c.surface, "[英/辞書]", prior));
            }
        }
    }

    // 3. Built-in common English word list (exact lowercase match):
    // Always offer BOTH Capitalized (`Hello`) and lowercase (`hello`),
    // putting the user's typed initial case slightly ahead!
    let is_common_en = COMMON_ENGLISH.binary_search(&lower.as_str()).is_ok();
    if is_common_en {
        let (first_form, second_form) = if started_upper {
            (title_str.clone(), lower.clone())
        } else {
            (lower.clone(), title_str.clone())
        };
        if !forms.iter().any(|(s, _, _)| s == &first_form) {
            forms.push((first_form, "[英語]", 2.6));
        }
        if !forms.iter().any(|(s, _, _)| s == &second_form) {
            forms.push((second_form, "[英語]", 2.2));
        }
    }

    // 4. Explicit CamelCase / user-cased form (e.g. `MyStruct`, `VS`, `TypeScript`)
    if explicit_camelcase {
        let exact = raw_ascii.to_string();
        if !forms.iter().any(|(s, _, _)| s == &exact) {
            forms.push((
                exact,
                "[英字]",
                if has_canonical.is_some() { 2.7 } else { 4.2 },
            ));
        }
        let pascal = capitalize_first(raw_ascii);
        if !forms.iter().any(|(s, _, _)| s == &pascal) {
            forms.push((
                pascal,
                "[英字]",
                if has_canonical.is_some() { 2.5 } else { 3.8 },
            ));
        }
    }

    // 5. Corpus unigram check in `ngram_v7.szng`
    let lower_uni = engine.dict.freq.exact_unigram(&lower);
    let title_uni = engine.dict.freq.exact_unigram(&title_str);
    let upper_uni = if lower.len() <= 6 {
        engine.dict.freq.exact_unigram(&upper_str)
    } else {
        0.0
    };

    if upper_uni > 0.12 && !forms.iter().any(|(s, _, _)| s == &upper_str) {
        forms.push((upper_str.clone(), "[英略語]", 2.5 + 2.0 * upper_uni));
    }
    if title_uni > 0.12 && !forms.iter().any(|(s, _, _)| s == &title_str) {
        forms.push((
            title_str.clone(),
            "[英語]",
            (if started_upper { 2.4 } else { 2.0 }) + 2.0 * title_uni,
        ));
    }
    if lower_uni > 0.12 && !forms.iter().any(|(s, _, _)| s == &lower) {
        forms.push((
            lower.clone(),
            "[英語]",
            (if started_upper { 2.0 } else { 2.4 }) + 2.0 * lower_uni,
        ));
    }

    // 6. Always ensure Capitalized & lowercase forms are present when romaji is broken OR
    // any English source matched, AND also append low-priority fallback English forms for
    // arbitrary identifiers (e.g. `Shift+S` `uzuri` -> `Suzuri` / `suzuri` after Japanese kanji)!
    let is_known_en = lex_exact_hit
        || has_canonical.is_some()
        || had_abbrev_hit
        || is_common_en
        || explicit_camelcase
        || lower_uni > 0.12
        || title_uni > 0.12
        || upper_uni > 0.12;

    if romaji_broken || is_known_en {
        let (p1, p2) = if started_upper {
            (title_str.clone(), lower.clone())
        } else {
            (lower.clone(), title_str.clone())
        };
        if !forms.iter().any(|(s, _, _)| s == &p1) {
            forms.push((p1, "[英字]", 1.9));
        }
        if !forms.iter().any(|(s, _, _)| s == &p2) {
            forms.push((p2, "[英字]", 1.5));
        }
        if lower.len() <= 4 && !forms.iter().any(|(s, _, _)| s == &upper_str) {
            forms.push((upper_str, "[英大文字]", 1.2));
        }
    } else if include_fallback_english && lower.len() >= 3 {
        // Low-priority English candidates appended behind Japanese kanji so users can still
        // select `Suzuri` / `suzuri` without leaving `▽` conversion, while never disrupting Japanese Top-3!
        let (p1, p2) = if started_upper {
            (title_str, lower.clone())
        } else {
            (lower.clone(), title_str)
        };
        forms.push((p1, "[英字]", -4.5));
        forms.push((p2, "[英字]", -4.8));
    }

    if forms.is_empty() {
        return Vec::new();
    }

    // Contextual scoring using left context (colloc + freq + history!)
    let cues = if !engine.dict.colloc.is_empty() || !engine.dict.sem.is_empty() {
        CollocTable::extract_left_cues(left_context, &[])
    } else {
        Default::default()
    };
    let sem_cache = if !engine.dict.sem.is_empty() {
        Some(engine.dict.sem.prepare_query(&cues))
    } else {
        None
    };

    let history = engine.history.prepare_query(&lower, left_context, &[]);
    let tails = suzuri_skk::freq::LeftTailCache::new(left_context);
    let mut ranked: Vec<RankedCandidate> = forms
        .into_iter()
        .map(|(surf, ann, base_prior)| {
            let st = engine.dict.freq.candidate_stats_cached(&tails, &surf, &surf);
            let cl = if !engine.dict.colloc.is_empty() {
                engine.dict.colloc.score_candidate(&cues, &surf, &surf)
            } else {
                Default::default()
            };
            let sm = sem_cache
                .as_ref()
                .map(|sc| engine.dict.sem.score_candidate(sc, &surf, &surf))
                .unwrap_or_default();
            let hist = history(&surf);

            let broken_boost = if romaji_broken { 4.5 } else { 0.0 };
            let camel_boost = if explicit_camelcase && has_canonical.is_none() && surf == capitalize_first(raw_ascii) {
                2.5
            } else {
                0.0
            };
            // Contextual English boost when left context contains ASCII/tech cues or katakana
            let ascii_ctx_boost = if left_context
                .chars()
                .rev()
                .take(12)
                .any(|c| c.is_ascii_alphabetic())
            {
                0.8
            } else {
                0.0
            };

            let score = base_prior
                + broken_boost
                + camel_boost
                + ascii_ctx_boost
                + 2.2 * st.surf_freq
                + 1.6 * st.left_bi
                + 1.8 * cl.near_max_pmi
                + 1.2 * cl.max_pmi
                + 1.2 * sm.near_max
                + engine.config.w_mru * hist.mru_score
                + engine.config.w_doc_repeat * hist.doc_repeat_score
                + engine.config.w_correction * hist.correction_delta;

            RankedCandidate {
                candidate: Candidate {
                    surface: surf.clone(),
                    stem: surf,
                    okuri: None,
                    reading: lower.clone(),
                    annotation: Some(ann.to_string()),
                    dict_prior: 0.9,
                    freq_prior: st.surf_freq,
                    is_explicit_okuri: false,
                    source: CandidateSource::DomainDict,
                    kind: CandidateKind::ProperNoun,
                },
                total_score: score,
                neural_score: score,
                history: hist,
            }
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.total_score
            .partial_cmp(&a.total_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    ranked
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

// Sorted canonical tech / brand / developer terms (`lowercase_key` -> `PreferredCasing`).
const CANONICAL_TECH: &[(&str, &str)] = &[
    ("4k", "4K"),
    ("ai", "AI"),
    ("android", "Android"),
    ("anthropic", "Anthropic"),
    ("api", "API"),
    ("apple", "Apple"),
    ("ar", "AR"),
    ("arch", "Arch"),
    ("aws", "AWS"),
    ("azure", "Azure"),
    ("bash", "Bash"),
    ("bgm", "BGM"),
    ("bluetooth", "Bluetooth"),
    ("bsd", "BSD"),
    ("bun", "Bun"),
    ("cargo", "Cargo"),
    ("cd", "CD"),
    ("cevio", "CeVIO"),
    ("chatgpt", "ChatGPT"),
    ("chrome", "Chrome"),
    ("ci", "CI"),
    ("claude", "Claude"),
    ("cli", "CLI"),
    ("cmake", "CMake"),
    ("codex", "Codex"),
    ("colab", "Colab"),
    ("copilot", "Copilot"),
    ("cpp", "C++"),
    ("cpu", "CPU"),
    ("css", "CSS"),
    ("cuda", "CUDA"),
    ("cursor", "Cursor"),
    ("cv", "CV"),
    ("db", "DB"),
    ("ddd", "DDD"),
    ("debian", "Debian"),
    ("deepseek", "DeepSeek"),
    ("deno", "Deno"),
    ("discord", "Discord"),
    ("dm", "DM"),
    ("dns", "DNS"),
    ("docker", "Docker"),
    ("emacs", "Emacs"),
    ("eof", "EOF"),
    ("fcitx", "Fcitx5"),
    ("fcitx5", "Fcitx5"),
    ("fedora", "Fedora"),
    ("ffi", "FFI"),
    ("figma", "Figma"),
    ("firefox", "Firefox"),
    ("flutter", "Flutter"),
    ("fps", "FPS"),
    ("gcp", "GCP"),
    ("gemini", "Gemini"),
    ("git", "Git"),
    ("github", "GitHub"),
    ("gitlab", "GitLab"),
    ("gnome", "GNOME"),
    ("golang", "Go"),
    ("google", "Google"),
    ("gpl", "GPL"),
    ("gpt", "GPT"),
    ("gpu", "GPU"),
    ("graphql", "GraphQL"),
    ("grpc", "gRPC"),
    ("gtk", "GTK"),
    ("gui", "GUI"),
    ("hazkey", "Hazkey"),
    ("hd", "HD"),
    ("html", "HTML"),
    ("http", "HTTP"),
    ("https", "HTTPS"),
    ("huggingface", "HuggingFace"),
    ("hyprland", "Hyprland"),
    ("id", "ID"),
    ("ide", "IDE"),
    ("ime", "IME"),
    ("io", "I/O"),
    ("ios", "iOS"),
    ("ip", "IP"),
    ("ipad", "iPad"),
    ("ipc", "IPC"),
    ("iphone", "iPhone"),
    ("java", "Java"),
    ("javascript", "JavaScript"),
    ("js", "JS"),
    ("json", "JSON"),
    ("jsonl", "JSONL"),
    ("jupyter", "Jupyter"),
    ("jwt", "JWT"),
    ("kaggle", "Kaggle"),
    ("kde", "KDE"),
    ("kitty", "Kitty"),
    ("kotlin", "Kotlin"),
    ("kpi", "KPI"),
    ("kubernetes", "Kubernetes"),
    ("latex", "LaTeX"),
    ("linux", "Linux"),
    ("llama", "Llama"),
    ("llm", "LLM"),
    ("llvm", "LLVM"),
    ("lua", "Lua"),
    ("macbook", "MacBook"),
    ("macos", "macOS"),
    ("markdown", "Markdown"),
    ("mcp", "MCP"),
    ("meltype", "Meltype"),
    ("meta", "Meta"),
    ("microsoft", "Microsoft"),
    ("mit", "MIT"),
    ("modal", "Modal"),
    ("mozc", "Mozc"),
    ("mv", "MV"),
    ("mvc", "MVC"),
    ("mysql", "MySQL"),
    ("neovim", "Neovim"),
    ("nextjs", "Next.js"),
    ("ng", "NG"),
    ("nintendo", "Nintendo"),
    ("nisa", "NISA"),
    ("nix", "Nix"),
    ("nixos", "NixOS"),
    ("nixpkgs", "nixpkgs"),
    ("nlp", "NLP"),
    ("nodejs", "Node.js"),
    ("notion", "Notion"),
    ("npm", "npm"),
    ("nvidia", "NVIDIA"),
    ("oauth", "OAuth"),
    ("obsidian", "Obsidian"),
    ("ok", "OK"),
    ("openai", "OpenAI"),
    ("opengl", "OpenGL"),
    ("orm", "ORM"),
    ("os", "OS"),
    ("oss", "OSS"),
    ("pc", "PC"),
    ("pdf", "PDF"),
    ("php", "PHP"),
    ("pipewire", "PipeWire"),
    ("playstation", "PlayStation"),
    ("pnpm", "pnpm"),
    ("postgresql", "PostgreSQL"),
    ("pr", "PR"),
    ("pty", "PTY"),
    ("pv", "PV"),
    ("py", "Python"),
    ("python", "Python"),
    ("pytorch", "PyTorch"),
    ("qt", "Qt"),
    ("qwen", "Qwen"),
    ("ram", "RAM"),
    ("react", "React"),
    ("redis", "Redis"),
    ("rest", "REST"),
    ("rpc", "RPC"),
    ("rpg", "RPG"),
    ("rs", "Rust"),
    ("rta", "RTA"),
    ("ruby", "Ruby"),
    ("rust", "Rust"),
    ("rustc", "rustc"),
    ("saas", "SaaS"),
    ("sdk", "SDK"),
    ("seo", "SEO"),
    ("simd", "SIMD"),
    ("skk", "SKK"),
    ("slack", "Slack"),
    ("sns", "SNS"),
    ("spotify", "Spotify"),
    ("sql", "SQL"),
    ("sqlite", "SQLite"),
    ("ssd", "SSD"),
    ("ssh", "SSH"),
    ("ssl", "SSL"),
    ("steam", "Steam"),
    ("svelte", "Svelte"),
    ("swift", "Swift"),
    ("synthv", "Synthesizer V"),
    ("systemd", "systemd"),
    ("tailwind", "Tailwind"),
    ("tcp", "TCP"),
    ("tdd", "TDD"),
    ("tensorflow", "TensorFlow"),
    ("tls", "TLS"),
    ("tmux", "tmux"),
    ("toml", "TOML"),
    ("ts", "TS"),
    ("tty", "TTY"),
    ("tv", "TV"),
    ("twitter", "Twitter"),
    ("typescript", "TypeScript"),
    ("ubuntu", "Ubuntu"),
    ("udp", "UDP"),
    ("ui", "UI"),
    ("unicode", "Unicode"),
    ("unix", "Unix"),
    ("url", "URL"),
    ("usb", "USB"),
    ("utau", "UTAU"),
    ("utf8", "UTF-8"),
    ("ux", "UX"),
    ("vim", "Vim"),
    ("vite", "Vite"),
    ("vocaloid", "VOCALOID"),
    ("voicevox", "VOICEVOX"),
    ("vpn", "VPN"),
    ("vr", "VR"),
    ("vs", "VS"),
    ("vscode", "VS Code"),
    ("vtuber", "VTuber"),
    ("vue", "Vue"),
    ("vulkan", "Vulkan"),
    ("wasm", "WebAssembly"),
    ("wayland", "Wayland"),
    ("webrtc", "WebRTC"),
    ("websocket", "WebSocket"),
    ("wifi", "Wi-Fi"),
    ("windows", "Windows"),
    ("wsl", "WSL"),
    ("xml", "XML"),
    ("xr", "XR"),
    ("yaml", "YAML"),
    ("youtube", "YouTube"),
    ("zenzai", "Zenzai"),
    ("zig", "Zig"),
    ("zsh", "zsh"),
];

// Sorted high-frequency everyday & developer English words.
const COMMON_ENGLISH: &[&str] = &[
    "about", "access", "account", "action", "active", "actual", "adapter", "address", "admin",
    "after", "again", "agent", "agree", "ahead", "alert", "align", "allow", "alpha", "already",
    "always", "amazon", "amount", "anchor", "angle", "animal", "answer", "apple", "apply",
    "archive", "area", "arg", "args", "array", "arrow", "article", "assert", "asset", "assign",
    "async", "attach", "attack", "audio", "audit", "auth", "author", "auto", "await", "award",
    "back", "backend", "backup", "badge", "balance", "banner", "base", "basic", "batch", "battery",
    "beach", "before", "begin", "below", "bench", "beta", "better", "between", "binary", "bind",
    "black", "blank", "block", "blog", "blue", "board", "body", "bold", "book", "bool", "boost",
    "boot", "border", "both", "bottom", "bound", "box", "brain", "branch", "brand", "break",
    "bridge", "brief", "bright", "bring", "broad", "broken", "browse", "browser", "brush", "bucket",
    "budget", "buffer", "bug", "build", "bundle", "button", "byte", "bytes", "cable", "cache",
    "call", "camera", "camp", "cancel", "canvas", "card", "care", "carry", "case", "cast", "catch",
    "center", "chain", "chair", "chance", "change", "channel", "chart", "chat", "cheap", "check",
    "child", "choice", "choose", "chunk", "circle", "city", "claim", "class", "clean", "clear",
    "click", "client", "clip", "clock", "clone", "close", "cloud", "cluster", "coach", "code",
    "coffee", "cold", "collect", "color", "column", "combo", "come", "command", "comment", "commit",
    "common", "compact", "compare", "compile", "complete", "compose", "compute", "concat", "config",
    "confirm", "connect", "console", "const", "contact", "contain", "content", "context", "control",
    "convert", "cookie", "cool", "copy", "core", "corner", "correct", "cost", "could", "count",
    "counter", "country", "couple", "course", "cover", "craft", "crash", "create", "credit",
    "cross", "crowd", "crypto", "cube", "curl", "current", "cursor", "curve", "custom", "cycle",
    "daemon", "daily", "damage", "dance", "dark", "dash", "data", "date", "dead", "deal", "debug",
    "decide", "decode", "deep", "default", "defer", "define", "degree", "delay", "delete", "delta",
    "demo", "dense", "deny", "depend", "deploy", "depth", "derive", "design", "desk", "desktop",
    "detail", "detect", "device", "dialog", "dict", "diff", "digit", "direct", "dirty", "disable",
    "disc", "disk", "display", "dist", "div", "docs", "domain", "done", "door", "double", "down",
    "download", "draft", "drag", "draw", "dream", "dress", "drift", "drink", "drive", "driver",
    "drop", "dual", "dump", "during", "dust", "duty", "dynamic", "each", "eager", "early", "earth",
    "east", "easy", "echo", "edge", "edit", "editor", "effect", "effort", "eight", "either",
    "element", "else", "email", "embed", "emit", "emoji", "empty", "enable", "encode", "end",
    "energy", "engine", "enjoy", "enough", "ensure", "enter", "entity", "entry", "enum", "env",
    "equal", "erase", "error", "escape", "eval", "even", "event", "ever", "every", "exact", "exam",
    "example", "except", "exec", "exist", "exit", "expand", "expect", "expire", "export", "expose",
    "expr", "extend", "extra", "face", "fact", "factor", "fade", "fail", "fair", "fall", "false",
    "family", "famous", "fancy", "fast", "fatal", "fault", "favor", "feature", "feed", "feedback",
    "feel", "fetch", "fiber", "field", "fifth", "fifty", "fight", "figure", "file", "fill", "film",
    "filter", "final", "find", "fine", "finger", "finish", "fire", "firm", "first", "fish", "fixed",
    "flag", "flags", "flake", "flame", "flash", "flat", "flex", "flight", "flip", "float", "floor",
    "flow", "fluid", "flush", "focus", "fold", "folder", "follow", "font", "food", "foot", "force",
    "fork", "form", "format", "forum", "forward", "found", "four", "frame", "free", "freeze",
    "fresh", "friend", "from", "front", "frozen", "fruit", "full", "func", "function", "fund",
    "funny", "future", "gain", "game", "garden", "gate", "gather", "gauge", "gear", "gender",
    "general", "genre", "gentle", "ghost", "giant", "gift", "girl", "give", "glad", "glass",
    "global", "globe", "glow", "glue", "goal", "gold", "good", "grace", "grade", "grain", "grand",
    "grant", "graph", "grasp", "grass", "gray", "great", "green", "grep", "grid", "grip", "ground",
    "group", "grow", "growth", "guard", "guess", "guest", "guide", "guild", "guilt", "guitar",
    "habit", "hack", "half", "hall", "hand", "handle", "hang", "happen", "happy", "hard", "harm",
    "hash", "hate", "have", "head", "header", "health", "hear", "heart", "heat", "heavy", "height",
    "hello", "help", "here", "hero", "hidden", "hide", "high", "hill", "hint", "hire", "history",
    "hobby", "hold", "hole", "home", "honest", "honor", "hook", "hope", "horn", "horse", "host",
    "hotel", "hour", "house", "hover", "huge", "human", "humor", "hundred", "hungry", "hunt",
    "hurry", "hybrid", "icon", "idea", "ideal", "ident", "idle", "ignore", "image", "impact",
    "impl", "import", "inbox", "index", "info", "infra", "init", "inject", "inline", "inner",
    "input", "insert", "inside", "inspect", "install", "instant", "int", "intent", "inter", "into",
    "intro", "invalid", "invite", "invoke", "iron", "island", "issue", "item", "items", "iter",
    "jacket", "jazz", "join", "joint", "joke", "journal", "judge", "juice", "jump", "june",
    "junior", "just", "keep", "kernel", "key", "keyboard", "keymap", "keys", "keyword", "kick",
    "kill", "kind", "king", "kitchen", "knee", "knife", "knock", "know", "label", "labor", "lack",
    "ladder", "lady", "lake", "lamp", "land", "lang", "large", "laser", "last", "late", "later",
    "latest", "launch", "layer", "layout", "lazy", "lead", "leader", "leaf", "league", "leak",
    "lean", "learn", "lease", "least", "leave", "left", "legacy", "legal", "legend", "length",
    "lens", "less", "lesson", "letter", "level", "lever", "lib", "library", "license", "life",
    "lift", "light", "like", "likely", "limit", "line", "linear", "link", "list", "listen", "lite",
    "little", "live", "load", "loader", "local", "locate", "lock", "log", "logger", "logic",
    "login", "logo", "logout", "long", "look", "lookup", "loop", "loose", "lord", "lose", "loss",
    "lost", "loud", "love", "lower", "loyal", "luck", "lucky", "lunch", "luxury", "machine",
    "macro", "magic", "mail", "main", "major", "make", "maker", "male", "mall", "manage", "manual",
    "many", "map", "march", "margin", "mark", "marker", "market", "mask", "mass", "master", "match",
    "math", "matrix", "matter", "mature", "max", "maybe", "mayor", "meal", "mean", "media",
    "medium", "meet", "member", "memo", "memory", "mental", "menu", "merge", "merit", "mesh",
    "message", "meta", "metal", "meter", "method", "metric", "micro", "middle", "might", "migrate",
    "mild", "mile", "milk", "mill", "million", "mind", "mine", "mini", "minimal", "minor", "minus",
    "minute", "mirror", "miss", "mission", "mistake", "mixed", "mobile", "mock", "modal", "mode",
    "model", "modem", "modern", "modify", "module", "moment", "money", "monitor", "monkey", "month",
    "mood", "moon", "moral", "more", "morning", "most", "mostly", "mother", "motion", "motor",
    "mount", "mouse", "mouth", "move", "movie", "much", "multi", "music", "must", "mute", "mutex",
    "mutual", "myself", "myth", "nail", "name", "narrow", "nation", "native", "nature", "near",
    "nearby", "nearly", "neat", "neck", "need", "needle", "negate", "neither", "neon", "nerve",
    "nest", "nested", "net", "network", "neural", "never", "new", "newly", "news", "next", "nice",
    "night", "nine", "ninja", "noble", "node", "noise", "none", "noon", "norm", "normal", "north",
    "nose", "not", "note", "notes", "nothing", "notice", "notify", "notion", "noun", "novel", "now",
    "null", "number", "nurse", "object", "obtain", "ocean", "odd", "offer", "office", "offline",
    "offset", "often", "okay", "older", "olive", "once", "one", "online", "only", "onto", "open",
    "opera", "option", "orange", "orbit", "order", "organ", "origin", "other", "ought", "ounce",
    "outer", "output", "outside", "over", "overall", "overlay", "override", "owner", "pack",
    "package", "packet", "pad", "padding", "page", "paid", "pain", "paint", "pair", "palace",
    "pale", "palm", "panel", "panic", "paper", "parade", "param", "parent", "park", "parse",
    "parser", "part", "partial", "party", "pass", "passwd", "paste", "patch", "path", "pattern",
    "pause", "pay", "payload", "payment", "peace", "peak", "pearl", "peer", "pen", "pencil",
    "pending", "people", "pepper", "percent", "perfect", "perform", "period", "permit", "person",
    "phase", "phone", "photo", "phrase", "piano", "pick", "picker", "picture", "piece", "pilot",
    "pin", "ping", "pink", "pipe", "pitch", "pixel", "place", "plain", "plan", "plane", "planet",
    "plant", "plate", "play", "player", "please", "plenty", "plot", "plug", "plugin", "plus",
    "pocket", "pod", "poem", "poet", "point", "pointer", "polar", "pole", "police", "policy",
    "polish", "poll", "pool", "poor", "pop", "popup", "port", "portal", "pose", "post", "poster",
    "potato", "pound", "pour", "powder", "power", "pragma", "praise", "pray", "preedit", "prefer",
    "prefix", "prepare", "present", "preset", "press", "pretty", "prev", "prevent", "preview",
    "price", "pride", "prime", "print", "printer", "prior", "prism", "privacy", "private", "prize",
    "probe", "problem", "proc", "process", "prod", "produce", "product", "profile", "profit",
    "program", "project", "promise", "promote", "prompt", "proof", "proper", "proto", "proud",
    "prove", "provide", "proxy", "public", "publish", "pull", "pulse", "pump", "punch", "pupil",
    "pure", "purple", "purpose", "purse", "push", "put", "puzzle", "quality", "quantum", "quarter",
    "queen", "query", "quest", "queue", "quick", "quiet", "quit", "quite", "quote", "race", "rack",
    "radar", "radio", "radius", "rage", "rail", "rain", "raise", "rally", "ram", "random", "range",
    "rank", "rapid", "rare", "rate", "rather", "ratio", "raw", "reach", "react", "read", "reader",
    "ready", "real", "really", "realm", "rear", "reason", "reboot", "rebuild", "recall", "recent",
    "recipe", "record", "recover", "rect", "recycle", "red", "reduce", "ref", "refer", "refine",
    "reflect", "reform", "refresh", "refuse", "regard", "regex", "region", "register", "regret",
    "regular", "reject", "relate", "relax", "relay", "release", "relief", "reload", "rely",
    "remain", "remark", "remedy", "remind", "remote", "remove", "rename", "render", "renew", "rent",
    "repair", "repeat", "replace", "replay", "reply", "repo", "report", "request", "require",
    "rescue", "reset", "resize", "resolve", "resort", "respect", "respond", "rest", "restart",
    "restore", "result", "resume", "retail", "retain", "retire", "retry", "return", "reuse",
    "reveal", "revenge", "reverse", "review", "revise", "revive", "revoke", "reward", "rhythm",
    "ribbon", "rice", "rich", "ride", "ridge", "rifle", "right", "rigid", "ring", "riot", "rise",
    "risk", "ritual", "rival", "river", "road", "roast", "robot", "robust", "rock", "rocket",
    "role", "roll", "roman", "roof", "room", "root", "rope", "rose", "rotate", "rough", "round",
    "route", "router", "routine", "row", "royal", "rubber", "rude", "ruin", "rule", "rules",
    "rumor", "run", "runner", "runtime", "rural", "rush", "rust", "sacred", "safe", "safety",
    "sail", "saint", "sake", "salad", "salary", "sale", "salmon", "salon", "salt", "same", "sample",
    "sand", "sandbox", "sanity", "sauce", "save", "saving", "scale", "scan", "scanner", "scare",
    "scatter", "scene", "schema", "scheme", "school", "science", "scope", "score", "scout", "scrap",
    "scratch", "screen", "script", "scroll", "seal", "search", "season", "seat", "second", "secret",
    "section", "sector", "secure", "seed", "seek", "seem", "segment", "seize", "select", "self",
    "sell", "sender", "senior", "sense", "sensor", "sentence", "series", "serious", "serve",
    "server", "service", "session", "set", "setting", "settle", "setup", "seven", "several",
    "severe", "shade", "shadow", "shaft", "shake", "shall", "shallow", "shame", "shape", "shard",
    "share", "shark", "sharp", "shave", "sheet", "shelf", "shell", "shelter", "shield", "shift",
    "shine", "ship", "shirt", "shock", "shoe", "shoot", "shop", "shore", "short", "shot", "should",
    "shout", "show", "shower", "shrink", "shut", "side", "sight", "sigma", "sign", "signal",
    "silent", "silk", "silly", "silver", "similar", "simple", "since", "sing", "singer", "single",
    "sink", "sister", "site", "size", "sketch", "ski", "skill", "skin", "skip", "skirt", "sky",
    "slab", "slack", "slam", "slash", "slate", "slave", "sleep", "slice", "slide", "slight", "slim",
    "slip", "slope", "slot", "slow", "small", "smart", "smash", "smell", "smile", "smoke", "smooth",
    "snack", "snake", "snap", "sneak", "snow", "soap", "soccer", "social", "sock", "socket", "soda",
    "sofa", "soft", "soil", "solar", "sold", "soldier", "sole", "solid", "solo", "solve", "solver",
    "some", "somehow", "someone", "song", "soon", "sorry", "sort", "soul", "sound", "soup",
    "source", "south", "space", "span", "spare", "spark", "sparse", "spawn", "speak", "speaker",
    "spec", "special", "speech", "speed", "spell", "spend", "sphere", "spice", "spider", "spike",
    "spin", "spiral", "spirit", "splash", "split", "spoil", "sponsor", "spoon", "sport", "spot",
    "spray", "spread", "spring", "sprint", "sprite", "squad", "square", "squeeze", "stable",
    "stack", "stadium", "staff", "stage", "stain", "stair", "stake", "stale", "stall", "stamp",
    "stand", "star", "stare", "start", "startup", "stash", "stat", "state", "static", "station",
    "stats", "status", "stay", "steady", "steak", "steal", "steam", "steel", "steep", "steer",
    "stem", "step", "steps", "stereo", "stick", "sticky", "stiff", "still", "sting", "stock",
    "stomach", "stone", "stool", "stop", "storage", "store", "storm", "story", "stove", "strain",
    "strand", "strange", "strap", "straw", "stream", "street", "stress", "strict", "stride",
    "strike", "string", "strip", "stripe", "strive", "stroke", "strong", "struct", "stub", "stuck",
    "studio", "study", "stuff", "style", "stylus", "sub", "subject", "submit", "subnet", "subtle",
    "suburb", "succeed", "success", "such", "sudden", "sudo", "suffer", "suffix", "sugar",
    "suggest", "suit", "suite", "sum", "summary", "summer", "summit", "sun", "sunday", "sunny",
    "sunset", "super", "supply", "support", "suppose", "sure", "surf", "surface", "surge", "survey",
    "survive", "suspect", "suspend", "sustain", "swap", "swarm", "swear", "sweat", "sweep", "sweet",
    "swell", "swift", "swim", "swing", "switch", "sword", "symbol", "sync", "syntax", "synth",
    "system", "tab", "table", "tablet", "tackle", "tag", "tail", "take", "tale", "talent", "talk",
    "tall", "tank", "tap", "tape", "target", "task", "taste", "tax", "taxi", "tea", "teach",
    "teacher", "team", "tear", "tech", "tell", "temp", "temper", "temple", "tempo", "ten", "tenant",
    "tend", "tender", "tennis", "tense", "tensor", "tent", "tenth", "term", "terms", "test",
    "tester", "text", "texture", "than", "thank", "thanks", "that", "thaw", "the", "theater",
    "their", "them", "theme", "then", "theory", "there", "thermal", "these", "they", "thick",
    "thief", "thin", "thing", "think", "third", "thirst", "thirty", "this", "thorn", "those",
    "though", "thought", "thread", "threat", "three", "throat", "throne", "through", "throw",
    "thrust", "thumb", "thunder", "thus", "tick", "ticket", "tide", "tidy", "tie", "tier", "tiger",
    "tight", "tile", "tilt", "timber", "time", "timer", "tiny", "tip", "tire", "tired", "tissue",
    "title", "toast", "today", "todo", "toggle", "toilet", "token", "tokens", "told", "toll",
    "tomato", "tomb", "tone", "tongue", "tonight", "too", "took", "tool", "toolkit", "tools",
    "tooth", "top", "topic", "torch", "tornado", "torque", "toss", "total", "touch", "tough",
    "tour", "toward", "towel", "tower", "town", "toxic", "toy", "trace", "tracer", "track",
    "tracker", "tract", "trade", "traffic", "tragic", "trail", "train", "trainer", "trait", "tram",
    "transit", "trap", "trash", "travel", "tray", "tread", "treat", "treaty", "tree", "trek",
    "trend", "trial", "tribe", "trick", "tried", "trigger", "trim", "trio", "trip", "triple",
    "triumph", "trivial", "troll", "troop", "trophy", "tropic", "trouble", "truck", "true", "truly",
    "trump", "trunk", "trust", "truth", "try", "tube", "tuck", "tuition", "tumble", "tuna", "tune",
    "tuner", "tunnel", "tuple", "turbo", "turf", "turn", "turtle", "tutor", "tweet", "twelve",
    "twenty", "twice", "twig", "twin", "twist", "two", "type", "typedef", "typeof", "typing",
    "ugly", "ultra", "unable", "unbox", "uncle", "under", "undo", "unfair", "unfold", "unify",
    "union", "unique", "unit", "unite", "unity", "unix", "unknown", "unless", "unlike", "unlock",
    "unpack", "unread", "unsafe", "unset", "until", "unused", "unwrap", "update", "upgrade",
    "upload", "upon", "upper", "upset", "uptime", "upward", "urban", "urge", "urgent", "usage",
    "use", "used", "useful", "user", "users", "using", "usual", "utf", "util", "utils", "utter",
    "vacant", "vacuum", "vague", "valid", "valley", "valor", "value", "values", "valve", "van",
    "vanish", "vapor", "var", "variable", "variant", "vary", "vast", "vault", "vec", "vector",
    "vegan", "vehicle", "veil", "vein", "velvet", "vendor", "venom", "vent", "venture", "venue",
    "verb", "verbal", "verdict", "verify", "verse", "version", "versus", "vertex", "very", "vessel",
    "vest", "vet", "veto", "via", "viable", "vibe", "vice", "victim", "victor", "victory", "video",
    "view", "viewer", "views", "vigor", "villa", "village", "vinyl", "violet", "violin", "viral",
    "virtual", "virtue", "virus", "visa", "visible", "vision", "visit", "visitor", "visual",
    "vital", "vivid", "vocal", "voice", "void", "volatile", "volt", "volume", "vote", "voter",
    "vouch", "vowel", "voyage", "wade", "wafer", "wage", "wagon", "waist", "wait", "waive", "wake",
    "walk", "wall", "wallet", "walnut", "wander", "want", "war", "ward", "ware", "warm", "warmth",
    "warn", "warning", "warp", "warrant", "warrior", "wash", "wasp", "waste", "watch", "water",
    "watt", "wave", "waves", "wax", "way", "weak", "wealth", "weapon", "wear", "weary", "weather",
    "weave", "web", "webapp", "webhook", "website", "wedding", "wedge", "weed", "week", "weekend",
    "weekly", "weep", "weigh", "weight", "weird", "welcome", "weld", "welfare", "well", "went",
    "were", "west", "western", "wet", "whale", "what", "wheat", "wheel", "when", "where", "whereas",
    "whether", "which", "while", "whip", "whirl", "whisk", "whisper", "whistle", "white", "who",
    "whoever", "whole", "whom", "whose", "why", "wicked", "wide", "widely", "widen", "wider",
    "widget", "widow", "width", "wife", "wild", "will", "willing", "willow", "win", "wind",
    "window", "wine", "wing", "wink", "winner", "winter", "wipe", "wire", "wired", "wisdom", "wise",
    "wish", "wit", "witch", "with", "within", "without", "witness", "wizard", "wolf", "woman",
    "women", "wonder", "wood", "wooden", "wool", "word", "words", "work", "worker", "working",
    "workout", "world", "worm", "worn", "worry", "worse", "worship", "worst", "worth", "worthy",
    "would", "wound", "wrap", "wrapper", "wrath", "wreath", "wreck", "wrench", "wrestle", "wrist",
    "write", "writer", "writing", "written", "wrong", "wrote", "yacht", "yaml", "yard", "yarn",
    "yawn", "yeah", "year", "yearly", "years", "yeast", "yell", "yellow", "yes", "yet", "yield",
    "yoga", "yoke", "yolk", "you", "young", "your", "yours", "youth", "zebra", "zen", "zero",
    "zest", "zig", "zigzag", "zinc", "zip", "zodiac", "zombie", "zone", "zoo", "zoom",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tech_and_english_tables_are_sorted() {
        for w in CANONICAL_TECH.windows(2) {
            assert!(w[0].0 < w[1].0, "CANONICAL_TECH not sorted: {:?} >= {:?}", w[0].0, w[1].0);
        }
        for w in COMMON_ENGLISH.windows(2) {
            assert!(w[0] < w[1], "COMMON_ENGLISH not sorted: {:?} >= {:?}", w[0], w[1]);
        }
    }

    #[test]
    fn broken_romaji_detection() {
        assert!(is_romaji_broken("ごおgれ", ""));
        assert!(is_romaji_broken("る", "st"));
        assert!(!is_romaji_broken("こで", ""));
        assert!(!is_romaji_broken("かん", "n"));
    }
}
