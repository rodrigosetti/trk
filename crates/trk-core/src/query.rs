//! The query language: one string of terms joined by implicit AND, parsed
//! into a typed AST and compiled to parameterised SQL over `issue_view i`.
//!
//! ```text
//! query  := term (WS term)*
//! term   := NOT? (pred | flag)
//! pred   := name op value | name 'in' '(' value (',' value)* ')'
//! op     := '=' | '!=' | '<' | '<=' | '>' | '>=' | '~'
//! flag   := 'ready' | 'blocked' | 'due' | 'stale-lease'
//! value  := word | quoted | 'me' | '.' | reltime
//! name   := id | state | priority | type | repo | epic | tag | reason | claimed-by | created-by
//!         | title | created | updated | closed | next-run | text | blocks | blocked-by
//! ```

use rusqlite::types::Value as SqlValue;
use winnow::ascii::{multispace0, multispace1};
use winnow::combinator::{alt, delimited, opt, preceded, repeat, separated, terminated};
use winnow::prelude::*;
use winnow::token::{any, none_of, take_while};

use crate::error::{Code, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Match,
}

impl Op {
    fn sql(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "IS NOT",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Match => "GLOB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Val {
    Word(String),
    Quoted(String),
}

impl Val {
    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Val::Word(s) | Val::Quoted(s) => s,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Ready,
    Blocked,
    Due,
    StaleLease,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Pred {
        negated: bool,
        name: String,
        op: Op,
        values: Vec<Val>,
        is_in: bool,
    },
    Flag {
        negated: bool,
        flag: Flag,
    },
}

// ----------------------------------------------------------------------
// Parser
// ----------------------------------------------------------------------

fn quoted(input: &mut &str) -> winnow::Result<String> {
    delimited(
        '"',
        repeat(0.., alt((preceded('\\', any), none_of(['"', '\\'])))).fold(
            String::new,
            |mut s, c| {
                s.push(c);
                s
            },
        ),
        '"',
    )
    .parse_next(input)
}

fn word(input: &mut &str) -> winnow::Result<String> {
    take_while(1.., |c: char| {
        !c.is_whitespace() && c != ',' && c != ')' && c != '(' && c != '"'
    })
    .map(String::from)
    .parse_next(input)
}

fn value(input: &mut &str) -> winnow::Result<Val> {
    alt((quoted.map(Val::Quoted), word.map(Val::Word))).parse_next(input)
}

fn name(input: &mut &str) -> winnow::Result<String> {
    (
        take_while(1, |c: char| c.is_ascii_alphabetic()),
        take_while(0.., |c: char| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')
        }),
    )
        .take()
        .map(String::from)
        .parse_next(input)
}

fn op(input: &mut &str) -> winnow::Result<Op> {
    alt((
        "!=".value(Op::Ne),
        "<=".value(Op::Le),
        ">=".value(Op::Ge),
        "=".value(Op::Eq),
        "<".value(Op::Lt),
        ">".value(Op::Gt),
        "~".value(Op::Match),
    ))
    .parse_next(input)
}

fn in_list(input: &mut &str) -> winnow::Result<Vec<Val>> {
    preceded(
        (multispace1, "in", multispace0, '('),
        terminated(
            separated(1.., delimited(multispace0, value, multispace0), ','),
            ')',
        ),
    )
    .parse_next(input)
}

fn negation(input: &mut &str) -> winnow::Result<bool> {
    opt(alt((
        terminated(alt(("NOT", "not")), multispace1).void(),
        "!".void(),
        "-".void(),
    )))
    .map(|o| o.is_some())
    .parse_next(input)
}

/// (negated, name, Some((op, values, `is_in`)) for predicates | None for flags)
type RawTerm = (bool, String, Option<(Op, Vec<Val>, bool)>);

fn term(input: &mut &str) -> winnow::Result<RawTerm> {
    let negated = negation.parse_next(input)?;
    let n = name.parse_next(input)?;
    let rest = opt(alt((
        in_list.map(|v| (Op::Eq, v, true)),
        (op, value).map(|(o, v)| (o, vec![v], false)),
    )))
    .parse_next(input)?;
    Ok((negated, n, rest))
}

/// Parse a sequence of flags and predicates without resolving their values.
///
/// # Errors
/// Returns `BadQuery` for malformed terms, unknown flags or missing separators.
pub fn parse(q: &str) -> Result<Vec<Term>> {
    let mut input = q.trim();
    let mut terms = vec![];
    while !input.is_empty() {
        let before = input;
        let (negated, n, rest) = term.parse_next(&mut input).map_err(|_| {
            Error::new(Code::BadQuery, format!("cannot parse query at '{before}'"))
                .with_hint("terms look like name=value, name in (a,b), text~\"words\", or a flag: ready blocked due stale-lease")
        })?;
        let t = if let Some((op, values, is_in)) = rest {
            Term::Pred {
                negated,
                name: n,
                op,
                values,
                is_in,
            }
        } else {
            let flag = match n.as_str() {
                "ready" => Flag::Ready,
                "blocked" => Flag::Blocked,
                "due" => Flag::Due,
                "stale-lease" => Flag::StaleLease,
                _ => {
                    return Err(Error::new(Code::BadQuery, format!("unknown flag '{n}'")).with_hint(
                        "flags are ready, blocked, due, stale-lease; predicates need an operator, e.g. state=open",
                    ));
                }
            };
            Term::Flag { negated, flag }
        };
        terms.push(t);
        let ws: winnow::Result<&str> = multispace0.parse_next(&mut input);
        let consumed_ws = ws.is_ok_and(|w| !w.is_empty());
        if !input.is_empty() && !consumed_ws {
            return Err(
                Error::new(Code::BadQuery, format!("unexpected input at '{input}'"))
                    .with_hint("separate terms with spaces; quote values containing spaces"),
            );
        }
    }
    Ok(terms)
}

// ----------------------------------------------------------------------
// Compiler
// ----------------------------------------------------------------------

pub trait QueryCtx {
    fn me(&self) -> Option<String>;
    fn now(&self) -> jiff::Timestamp;
    /// Resolve an issue reference used by a relationship predicate.
    ///
    /// # Errors
    /// Fails if the reference cannot be resolved in this query context.
    fn resolve_id(&self, s: &str) -> Result<String>;
}

pub struct Compiled {
    pub where_sql: String,
    pub params: Vec<SqlValue>,
}

enum Target {
    Column(&'static str),
    Time(&'static str),
    Text,
    Repository,
    Tag,
    /// Issues that block the given one.
    Blocks,
    /// Issues blocked by the given one.
    BlockedBy,
}

const NAMES: &str = "id state priority type repo epic tag reason claimed-by created-by title created updated closed next-run text blocks blocked-by";

fn target(name: &str) -> Result<Target> {
    Ok(match name {
        "id" => Target::Column("i.id"),
        "state" | "status" => Target::Column("i.state"),
        "priority" => Target::Column("i.priority"),
        "type" => Target::Column("i.type"),
        "repo" => Target::Repository,
        "epic" => Target::Column("i.epic"),
        "tag" => Target::Tag,
        "reason" => Target::Column("i.close_reason"),
        "claimed-by" => Target::Column("i.claimant"),
        "created-by" => Target::Column("i.created_by"),
        "title" => Target::Column("i.title"),
        "created" => Target::Time("i.created_at"),
        "updated" => Target::Time("i.updated_at"),
        "closed" => Target::Time("i.closed_at"),
        "next-run" => Target::Time("i.next_check_at COLLATE trk_timestamp"),
        "text" => Target::Text,
        "blocks" => Target::Blocks,
        "blocked-by" => Target::BlockedBy,
        n => {
            return Err(Error::new(Code::BadQuery, format!("unknown name '{n}'"))
                .with_hint(format!("names: {NAMES}")));
        }
    })
}

fn is_glob(s: &str) -> bool {
    s.contains('*') || s.contains('?') || s.contains('[')
}

/// Resolve `me` and relative times.
fn resolve_value(v: &Val, ctx: &dyn QueryCtx, time: bool) -> Result<SqlValue> {
    let raw = v.text();
    if let Val::Word(w) = v
        && w == "me"
    {
        return ctx.me().map(SqlValue::Text).ok_or_else(|| {
            Error::new(Code::BadQuery, "'me' used but no acting actor is known")
                .with_hint("set user.email in config.toml, TRK_ACTOR, or --as")
        });
    }
    if time {
        return Ok(SqlValue::Text(resolve_time(raw, ctx.now())?));
    }
    if let Ok(n) = raw.parse::<i64>()
        && matches!(v, Val::Word(_))
    {
        return Ok(SqlValue::Integer(n));
    }
    Ok(SqlValue::Text(raw.to_string()))
}

/// `-7d`, `-12h`, `-30m` relative to now; dates and RFC 3339 timestamps as is.
///
/// # Errors
/// Returns `BadQuery` for unrecognized times and offsets outside the timestamp range.
pub fn resolve_time(raw: &str, now: jiff::Timestamp) -> Result<String> {
    if let Some(rel) = raw.strip_prefix('-').or_else(|| raw.strip_prefix('+')) {
        let d = crate::config::parse_duration(rel)
            .map_err(|_| Error::new(Code::BadQuery, format!("invalid relative time '{raw}'")))?;
        let ts = if raw.starts_with('-') {
            now.checked_sub(d)
        } else {
            now.checked_add(d)
        }
        .map_err(|_| {
            Error::new(
                Code::BadQuery,
                format!("relative time out of range '{raw}'"),
            )
        })?;
        return Ok(ts.to_string());
    }
    if raw == "now" {
        return Ok(now.to_string());
    }
    if let Ok(d) = raw.parse::<jiff::civil::Date>() {
        return Ok(format!("{d}T00:00:00Z"));
    }
    if let Ok(ts) = raw.parse::<jiff::Timestamp>() {
        return Ok(ts.to_string());
    }
    Err(Error::new(Code::BadQuery, format!("invalid time '{raw}'"))
        .with_hint("use -7d, -12h, 2026-11-01, or an RFC 3339 timestamp"))
}

/// SQL fragment comparing `expr` to one value with `op`.
fn cmp(expr: &str, op: Op, v: SqlValue, params: &mut Vec<SqlValue>) -> String {
    match (&op, &v) {
        (Op::Match, SqlValue::Text(s)) if !is_glob(s) => {
            params.push(SqlValue::Text(format!("%{s}%")));
            format!("{expr} LIKE ?")
        }
        (Op::Eq, SqlValue::Text(s)) if is_glob(s) => {
            params.push(v);
            format!("{expr} GLOB ?")
        }
        (Op::Ne, SqlValue::Text(s)) if is_glob(s) => {
            params.push(v);
            format!("({expr} IS NULL OR {expr} NOT GLOB ?)")
        }
        _ => {
            params.push(v);
            format!("{expr} {} ?", op.sql())
        }
    }
}

/// Effective blockers, independent of filters on the outer issue. A dangling
/// source is never evidence of completion, even for an ANY join.
pub(crate) const BLOCKING_EDGES: &str = "
    SELECT d.src, d.dst FROM dep d
    JOIN issue target ON target.id = d.dst
    LEFT JOIN issue b ON b.id = d.src
    WHERE b.id IS NULL OR (
        (b.state <> 'closed' OR b.close_reason IS NOT 'done')
        AND (target.blocker_mode = 'all' OR NOT EXISTS (
            SELECT 1 FROM dep alternative JOIN issue done ON done.id = alternative.src
            WHERE alternative.dst = d.dst AND done.state = 'closed' AND done.close_reason = 'done'
        ))
    )";

// Graph waits set a due time only for a newly actionable observation. A
// superseded worker request from this wait must not hide that new observation.
pub(crate) const CHECKABLE: &str = "i.state = 'waiting' AND EXISTS (
    SELECT 1 FROM accepted_wait w WHERE w.issue_id = i.id
    AND w.revision = (SELECT max(revision) FROM accepted_wait WHERE issue_id = i.id)
    AND json_extract(w.snapshot, '$.kind') = 'gated'
    AND CASE WHEN json_extract(w.snapshot, '$.handler.kind') = 'blockers_satisfied'
        THEN i.next_check_at IS NOT NULL
        ELSE NOT EXISTS (SELECT 1 FROM event e WHERE e.issue_id=i.id AND e.seq>w.revision
            AND e.op='note' AND json_extract(e.payload,'$.worker_resume.wait_id')=w.wait_id)
        END)";

pub(crate) fn ready_predicate() -> String {
    format!("i.state = 'open' AND NOT EXISTS (SELECT 1 FROM ({BLOCKING_EDGES}) WHERE dst = i.id)")
}

/// Compile parsed terms into a filter and its bound values.
///
/// # Errors
/// Rejects unsupported fields and operators, invalid times and unresolved
/// actor or issue references.
pub fn compile(terms: &[Term], ctx: &dyn QueryCtx) -> Result<Compiled> {
    let mut parts = vec![];
    let mut params: Vec<SqlValue> = vec![];
    for t in terms {
        let (negated, sql) = match t {
            Term::Flag { negated, flag } => {
                let sql = match flag {
                    Flag::Ready => ready_predicate(),
                    Flag::Blocked => format!(
                        "i.state <> 'closed' AND EXISTS (SELECT 1 FROM ({BLOCKING_EDGES}) WHERE dst = i.id)"
                    ),
                    Flag::Due => {
                        params.push(SqlValue::Text(ctx.now().to_string()));
                        format!(
                            "({CHECKABLE} AND (i.next_check_at IS NULL OR i.next_check_at COLLATE trk_timestamp <= ?))"
                        )
                    }
                    Flag::StaleLease => {
                        params.push(SqlValue::Text(crate::model::fmt_ts(ctx.now())));
                        "(i.lease_until IS NOT NULL AND i.lease_until < ?)".to_string()
                    }
                };
                (*negated, sql)
            }
            Term::Pred {
                negated,
                name,
                op,
                values,
                is_in,
            } => {
                let tgt = target(name)?;
                let time = matches!(tgt, Target::Time(_));
                let one = |v: &Val, params: &mut Vec<SqlValue>| -> Result<String> {
                    Ok(match &tgt {
                        Target::Column(c) => {
                            if *c == "i.epic" && v.text().is_empty() {
                                match op {
                                    Op::Eq => return Ok(format!("{c} IS NULL")),
                                    Op::Ne => return Ok(format!("{c} IS NOT NULL")),
                                    _ => {}
                                }
                            }
                            if *c == "i.id" {
                                // Even an all-numeric ID can have significant leading zeroes.
                                let id = if *op == Op::Eq && !is_glob(v.text()) {
                                    ctx.resolve_id(v.text())?
                                } else {
                                    v.text().to_owned()
                                };
                                return Ok(cmp(c, *op, SqlValue::Text(id), params));
                            }
                            let sv = resolve_value(v, ctx, false)?;
                            let sv = match sv {
                                SqlValue::Integer(n) => SqlValue::Text(n.to_string()),
                                x => x,
                            };
                            let sv = if *c == "i.priority" {
                                match sv {
                                    SqlValue::Text(s) => SqlValue::Text(s.to_ascii_uppercase()),
                                    x => x,
                                }
                            } else {
                                sv
                            };
                            cmp(c, *op, sv, params)
                        }
                        Target::Time(c) => cmp(c, *op, resolve_value(v, ctx, time)?, params),
                        Target::Repository => match (*op, v.text(), *is_in) {
                            (Op::Eq, "none", false) => "i.repository_id IS NULL".into(),
                            (Op::Ne, "none", false) => "i.repository_id IS NOT NULL".into(),
                            _ => {
                                return Err(Error::new(
                                    Code::BadQuery,
                                    "use repo=none, repo!=none or --repo PATH",
                                ));
                            }
                        },
                        Target::Tag => {
                            if !matches!(op, Op::Eq | Op::Ne) {
                                return Err(Error::new(
                                    Code::BadQuery,
                                    "tag supports only =, != and in",
                                ));
                            }
                            let sql = if v.text().is_empty() {
                                "NOT EXISTS (SELECT 1 FROM json_each(i.tags))"
                            } else {
                                params.push(SqlValue::Text(v.text().to_owned()));
                                "EXISTS (SELECT 1 FROM json_each(i.tags) t WHERE t.value = ?)"
                            };
                            if *op == Op::Ne {
                                format!("NOT ({sql})")
                            } else {
                                sql.to_string()
                            }
                        }
                        Target::Text => {
                            let q = match v {
                                Val::Quoted(s) => format!("\"{}\"", s.replace('"', "\"\"")),
                                Val::Word(s) => s.clone(),
                            };
                            params.push(SqlValue::Text(q));
                            let e = "i.id IN (SELECT issue_id FROM search WHERE search MATCH ?)"
                                .to_string();
                            if *op == Op::Ne { format!("NOT {e}") } else { e }
                        }
                        Target::Blocks | Target::BlockedBy => {
                            let other = ctx.resolve_id(v.text())?;
                            params.push(SqlValue::Text(other));
                            let e = if matches!(tgt, Target::Blocks) {
                                "EXISTS (SELECT 1 FROM dep d WHERE d.src = i.id AND d.dst = ?)"
                            } else {
                                "EXISTS (SELECT 1 FROM dep d WHERE d.dst = i.id AND d.src = ?)"
                            };
                            if *op == Op::Ne {
                                format!("NOT {e}")
                            } else {
                                e.to_string()
                            }
                        }
                    })
                };
                let sql = if *is_in {
                    let mut ors = vec![];
                    for v in values {
                        ors.push(one(v, &mut params)?);
                    }
                    format!("({})", ors.join(" OR "))
                } else {
                    one(&values[0], &mut params)?
                };
                (*negated, sql)
            }
        };
        parts.push(if negated {
            format!("NOT coalesce(({sql}), 0)")
        } else {
            format!("({sql})")
        });
    }
    Ok(Compiled {
        where_sql: if parts.is_empty() {
            "1".into()
        } else {
            parts.join(" AND ")
        },
        params,
    })
}

/// ORDER BY clause for `--sort`. A leading `-` sorts descending. Without
/// one, issues are ordered by priority then age.
///
/// # Errors
/// Returns `BadArgs` if any requested sort field is unknown.
pub fn order_by(sort: Option<&str>) -> Result<String> {
    let Some(sort) = sort else {
        return Ok("i.priority, i.created_at, i.id".into());
    };
    let mut out = vec![];
    for part in sort.split(',') {
        let (desc, name) = match part.strip_prefix('-') {
            Some(n) => (true, n),
            None => (false, part),
        };
        let col = match name {
            "id" => "i.id",
            "state" | "status" => "i.state",
            "title" => "i.title",
            "priority" => "i.priority",
            "type" => "i.type",
            "epic" => "i.epic",
            "created" => "i.created_at",
            "updated" => "i.updated_at",
            "closed" => "i.closed_at",
            "claimed-by" => "i.claimant",
            "lease" => "i.lease_until",
            "next-run" => "i.next_check_at COLLATE trk_timestamp",
            f => {
                return Err(Error::new(
                    Code::BadArgs,
                    format!("cannot sort by '{f}'"),
                )
                .with_hint("sort by: id state title priority type epic created updated closed claimed-by lease next-run"));
            }
        };
        out.push(format!(
            "{col} {}{}",
            if desc { "DESC" } else { "ASC" },
            if name == "epic" { " NULLS LAST" } else { "" }
        ));
    }
    out.push("i.id".into());
    Ok(out.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_examples() {
        let t = parse("type=research priority=P1 state!=closed").unwrap();
        assert_eq!(t.len(), 3);
        let t = parse("state in (open,waiting) closed>-7d reason=done").unwrap();
        assert!(matches!(&t[0], Term::Pred { is_in: true, values, .. } if values.len() == 2));
        assert!(
            matches!(&t[1], Term::Pred { op: Op::Gt, values, .. } if values[0] == Val::Word("-7d".into()))
        );
        let t = parse("claimed-by=agent:claude-code:*").unwrap();
        assert!(
            matches!(&t[0], Term::Pred { name, values, .. } if name == "claimed-by" && values[0].text() == "agent:claude-code:*")
        );
        let t = parse("ready priority=P1").unwrap();
        assert!(matches!(
            t[0],
            Term::Flag {
                flag: Flag::Ready,
                negated: false
            }
        ));
        let t = parse("text~\"feature flag\"").unwrap();
        assert!(
            matches!(&t[0], Term::Pred { op: Op::Match, values, .. } if values[0] == Val::Quoted("feature flag".into()))
        );
        let t = parse("NOT blocked !due blocks=orch-1").unwrap();
        assert!(matches!(
            t[0],
            Term::Flag {
                flag: Flag::Blocked,
                negated: true
            }
        ));
        assert!(matches!(
            t[1],
            Term::Flag {
                flag: Flag::Due,
                negated: true
            }
        ));
        assert!(matches!(&t[2], Term::Pred { name, .. } if name == "blocks"));
        assert!(parse("bogus").is_err());
        assert!(parse("state=a\"b").is_err());
        assert_eq!(parse("").unwrap(), Vec::<Term>::new());
    }

    #[test]
    fn next_run_queries_and_sorting_use_existing_database_column() {
        assert!(matches!(
            target("next-run").unwrap(),
            Target::Time("i.next_check_at COLLATE trk_timestamp")
        ));
        assert!(target("next-check").is_err());
        assert_eq!(
            order_by(Some("next-run,-priority")).unwrap(),
            "i.next_check_at COLLATE trk_timestamp ASC, i.priority DESC, i.id"
        );
        assert!(order_by(Some("next-check")).is_err());
    }

    #[test]
    fn times() {
        let now: jiff::Timestamp = "2026-11-20T12:00:00Z".parse().unwrap();
        assert_eq!(resolve_time("-7d", now).unwrap(), "2026-11-13T12:00:00Z");
        assert_eq!(resolve_time("-12h", now).unwrap(), "2026-11-20T00:00:00Z");
        assert_eq!(
            resolve_time("2026-11-01", now).unwrap(),
            "2026-11-01T00:00:00Z"
        );
        assert!(resolve_time("yesterday", now).is_err());
        for (offset, boundary) in [("-1s", jiff::Timestamp::MIN), ("+1s", jiff::Timestamp::MAX)] {
            assert_eq!(
                resolve_time(offset, boundary).unwrap_err().code(),
                Code::BadQuery
            );
        }
    }
}
