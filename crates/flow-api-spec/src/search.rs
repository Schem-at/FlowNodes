//! Fast fuzzy and plain-language intent search over the Flow API specification and guides.

use crate::{API_SPECS, ApiCategory, ApiSpec, GuideDoc, GuideSection, SCRIPT_GUIDES};

#[derive(Clone, Copy, Debug)]
pub enum SearchHitKind {
    Api(&'static ApiSpec),
    Guide {
        guide: &'static GuideDoc,
        section: Option<&'static GuideSection>,
    },
}

impl PartialEq for SearchHitKind {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Api(a), Self::Api(b)) => a.id == b.id,
            (
                Self::Guide {
                    guide: ga,
                    section: sa,
                },
                Self::Guide {
                    guide: gb,
                    section: sb,
                },
            ) => ga.slug == gb.slug && sa.map(|s| s.id) == sb.map(|s| s.id),
            _ => false,
        }
    }
}

impl Eq for SearchHitKind {}

#[derive(Clone, Copy, Debug)]
pub struct ReferenceHit {
    pub score: u32,
    pub kind: SearchHitKind,
}

/// Fuzzy + plain-language intent search over API entries and/or guides.
/// Lower `score` is better.
pub fn search_reference(
    query: &str,
    category: Option<ApiCategory>,
    include_api: bool,
    include_guides: bool,
) -> Vec<ReferenceHit> {
    let q = query.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().filter(|t| !t.is_empty()).collect();
    let mut hits = Vec::new();

    if include_api {
        for spec in API_SPECS {
            if let Some(cat) = category
                && spec.category != cat
            {
                continue;
            }
            if tokens.is_empty() {
                hits.push(ReferenceHit {
                    score: 0,
                    kind: SearchHitKind::Api(spec),
                });
                continue;
            }
            if let Some(score) = score_api_spec(spec, &q, &tokens) {
                hits.push(ReferenceHit {
                    score,
                    kind: SearchHitKind::Api(spec),
                });
            }
        }
    }

    if include_guides && category.is_none() {
        for guide in SCRIPT_GUIDES {
            if tokens.is_empty() {
                hits.push(ReferenceHit {
                    score: guide.order as u32,
                    kind: SearchHitKind::Guide {
                        guide,
                        section: None,
                    },
                });
                continue;
            }
            if let Some(best) = score_guide(guide, &q, &tokens) {
                hits.push(best);
            }
        }
    }

    if !tokens.is_empty() {
        hits.sort_by_key(|h| h.score);
    }
    hits
}

fn score_api_spec(spec: &ApiSpec, full_q: &str, tokens: &[&str]) -> Option<u32> {
    let name_l = spec.name.to_ascii_lowercase();
    let id_l = spec.id.to_ascii_lowercase();
    let title_l = spec.display_title().to_ascii_lowercase();
    let recv_l = spec.receiver.trim_end_matches('#').to_ascii_lowercase();
    let sum_l = spec.summary.to_ascii_lowercase();
    let det_l = spec.details.to_ascii_lowercase();
    let sig_l = spec.signature.to_ascii_lowercase();

    // Direct exact / prefix fast paths for full query
    if name_l == full_q || id_l == full_q || title_l == full_q {
        return Some(0);
    }
    if name_l.starts_with(full_q) || title_l.starts_with(full_q) {
        return Some(10);
    }

    let mut total: u32 = 0;
    for &tok in tokens {
        let tok_score = if name_l == tok || recv_l == tok {
            5
        } else if name_l.starts_with(tok) || id_l.starts_with(tok) {
            15
        } else if name_l.contains(tok) {
            18
        } else if spec.keywords.iter().any(|kw| kw.eq_ignore_ascii_case(tok)) {
            20
        } else if spec
            .keywords
            .iter()
            .any(|kw| kw.to_ascii_lowercase().starts_with(tok))
        {
            30
        } else if title_l.contains(tok) {
            40
        } else if spec
            .keywords
            .iter()
            .any(|kw| kw.to_ascii_lowercase().contains(tok))
        {
            50
        } else if sum_l.contains(tok) || sig_l.contains(tok) {
            70
        } else if spec
            .options
            .iter()
            .any(|o| o.name.to_ascii_lowercase().contains(tok))
            || spec
                .params
                .iter()
                .any(|p| p.name.to_ascii_lowercase().contains(tok))
        {
            80
        } else if det_l.contains(tok) || spec.errors.to_ascii_lowercase().contains(tok) {
            100
        } else if let Some(fuzz) = fuzzy_subsequence_penalty(&name_l, tok) {
            120 + fuzz
        } else if let Some(fuzz) = fuzzy_subsequence_penalty(&title_l, tok) {
            140 + fuzz
        } else {
            return None;
        };
        total += tok_score;
    }
    Some(total)
}

fn score_guide(guide: &'static GuideDoc, _full_q: &str, tokens: &[&str]) -> Option<ReferenceHit> {
    let g_title = guide.title.to_ascii_lowercase();
    let g_excerpt = guide.excerpt.to_ascii_lowercase();

    // Check individual sections first for high-precision jumps
    let mut best_sec: Option<(u32, &'static GuideSection)> = None;
    for sec in guide.sections {
        let s_title = sec.title.to_ascii_lowercase();
        let mut s_total = 0u32;
        let mut matched_all = true;
        for &tok in tokens {
            if s_title.contains(tok) {
                s_total += 35;
            } else if g_title.contains(tok) {
                s_total += 55;
            } else if sec.body_contains_ci(tok) {
                s_total += 90;
            } else {
                matched_all = false;
                break;
            }
        }
        if matched_all {
            if best_sec.is_none_or(|(b, _)| s_total < b) {
                best_sec = Some((s_total, sec));
            }
        }
    }

    if let Some((score, sec)) = best_sec {
        return Some(ReferenceHit {
            score,
            kind: SearchHitKind::Guide {
                guide,
                section: Some(sec),
            },
        });
    }

    // Fallback: match guide title + excerpt
    let mut g_total = 0u32;
    for &tok in tokens {
        if g_title.contains(tok) {
            g_total += 45;
        } else if g_excerpt.contains(tok) {
            g_total += 85;
        } else {
            return None;
        }
    }
    Some(ReferenceHit {
        score: g_total,
        kind: SearchHitKind::Guide {
            guide,
            section: None,
        },
    })
}

/// Ordered subsequence match (`"smu"` matches `"smoothunion"`). Returns small gap penalty.
fn fuzzy_subsequence_penalty(haystack: &str, needle: &str) -> Option<u32> {
    if needle.len() < 2 {
        return None;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    let mut hi = 0usize;
    let mut gaps = 0u32;
    for (ni, &ch) in nb.iter().enumerate() {
        let mut found = None;
        while hi < hb.len() {
            if hb[hi] == ch {
                found = Some(hi);
                hi += 1;
                break;
            }
            if ni > 0 {
                gaps += 1;
            }
            hi += 1;
        }
        found?;
    }
    Some(gaps.min(60))
}
