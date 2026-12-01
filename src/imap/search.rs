//! SEARCH command.

use super::parser::SearchKey;
use super::session::{blocking, Outcome, Session};
use crate::dates::{day_number, day_of_timestamp};
use crate::mime::{self, Part};
use crate::store::{self, Mailbox, MsgRow, Store};

struct Ctx<'a> {
    seq: u32,
    max_seq: u32,
    max_uid: u32,
    row: &'a MsgRow,
    store: &'a Store,
    mb: &'a Mailbox,
    content: Option<Option<(Vec<u8>, Part)>>,
}

impl<'a> Ctx<'a> {
    fn content(&mut self) -> Option<&(Vec<u8>, Part)> {
        if self.content.is_none() {
            let loaded = self.store.read_message(self.mb, &self.row.file).ok().map(|d| {
                let p = mime::parse(&d);
                (d, p)
            });
            self.content = Some(loaded);
        }
        self.content.as_ref().unwrap().as_ref()
    }
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    hay.to_lowercase().contains(&needle.to_lowercase())
}

fn needs_content(k: &SearchKey) -> bool {
    match k {
        SearchKey::Header(..) | SearchKey::Body(_) | SearchKey::Text(_) => true,
        SearchKey::And(v) => v.iter().any(needs_content),
        SearchKey::Or(a, b) => needs_content(a) || needs_content(b),
        SearchKey::Not(a) => needs_content(a),
        _ => false,
    }
}

fn header_matches(p: &Part, field: &str, value: &str) -> bool {
    let field = match field {
        "FROM" | "TO" | "CC" | "BCC" | "SUBJECT" => field.to_string(),
        f => f.to_string(),
    };
    p.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(&field)).any(|(_, v)| {
        if value.is_empty() {
            return true;
        }
        let raw = String::from_utf8_lossy(v);
        contains_ci(&raw, value) || contains_ci(&mime::decode_header(v), value)
    })
}

fn eval(k: &SearchKey, c: &mut Ctx) -> bool {
    let row = c.row;
    match k {
        SearchKey::All => true,
        SearchKey::And(v) => {
            // cheap keys first is a nice optimisation, but order is fine
            v.iter().all(|x| eval(x, c))
        }
        SearchKey::Or(a, b) => eval(a, c) || eval(b, c),
        SearchKey::Not(a) => !eval(a, c),
        SearchKey::Seq(set) => set.contains(c.seq, c.max_seq),
        SearchKey::Uid(set) => set.contains(row.uid, c.max_uid),
        SearchKey::Flag(f, want) => store::has_flag(&row.flags, f) == *want,
        SearchKey::Keyword(f, want) => store::has_flag(&row.flags, f) == *want,
        SearchKey::New | SearchKey::Recent => false,
        SearchKey::Old => true,
        SearchKey::Larger(n) => row.size > *n,
        SearchKey::Smaller(n) => row.size < *n,
        SearchKey::Before(d) => day_of_timestamp(row.internal_date) < day_number(*d),
        SearchKey::On(d) => day_of_timestamp(row.internal_date) == day_number(*d),
        SearchKey::Since(d) => day_of_timestamp(row.internal_date) >= day_number(*d),
        SearchKey::SentBefore(d) | SearchKey::SentOn(d) | SearchKey::SentSince(d) => {
            let sd = if row.sent_day != 0 { row.sent_day } else { day_of_timestamp(row.internal_date) };
            let dn = day_number(*d);
            match k {
                SearchKey::SentBefore(_) => sd < dn,
                SearchKey::SentOn(_) => sd == dn,
                _ => sd >= dn,
            }
        }
        SearchKey::Header(f, v) => match c.content() {
            Some((_, p)) => header_matches(p, f, v),
            None => false,
        },
        SearchKey::Body(v) => match c.content() {
            Some((d, p)) => {
                let mut text = String::new();
                mime::extract_text(p, d, &mut text);
                if text.is_empty() {
                    text = String::from_utf8_lossy(&d[p.body_start.min(d.len())..]).into_owned();
                }
                contains_ci(&text, v)
            }
            None => false,
        },
        SearchKey::Text(v) => match c.content() {
            Some((d, p)) => {
                let hdr = &d[..p.body_start.min(d.len())];
                if contains_ci(&String::from_utf8_lossy(hdr), v) || contains_ci(&mime::decode_header(hdr), v) {
                    return true;
                }
                let mut text = String::new();
                mime::extract_text(p, d, &mut text);
                if text.is_empty() {
                    text = String::from_utf8_lossy(&d[p.body_start.min(d.len())..]).into_owned();
                }
                contains_ci(&text, v)
            }
            None => false,
        },
    }
}

impl Session {
    pub(crate) fn search(&mut self, uid_mode: bool, key: &SearchKey) -> anyhow::Result<Outcome> {
        let sel = self.sel.as_ref().unwrap();
        let mb = sel.mb.clone();
        let uids = sel.uids.clone();
        let store = self.ctx.store.clone();
        let max_seq = uids.len() as u32;
        let max_uid = uids.last().copied().unwrap_or(0);
        let deep = needs_content(key);
        let hits: Vec<u32> = blocking(|| -> anyhow::Result<Vec<u32>> {
            let mut hits = Vec::new();
            for chunk in uids.chunks(2000) {
                let rows = store.fetch_rows(mb.id, chunk, false)?;
                let by_uid: std::collections::HashMap<u32, &MsgRow> = rows.iter().map(|r| (r.uid, r)).collect();
                for u in chunk {
                    let Some(row) = by_uid.get(u) else { continue };
                    let seq = uids.binary_search(u).map(|i| i as u32 + 1).unwrap_or(0);
                    let mut c = Ctx {
                        seq,
                        max_seq,
                        max_uid,
                        row,
                        store: &store,
                        mb: &mb,
                        content: if deep { None } else { Some(None) },
                    };
                    if eval(key, &mut c) {
                        hits.push(if uid_mode { *u } else { seq });
                    }
                }
            }
            Ok(hits)
        })?;
        let mut line = String::from("SEARCH");
        for h in hits {
            line.push(' ');
            line.push_str(&h.to_string());
        }
        self.untagged(&line);
        Ok(Outcome::Ok("SEARCH completed".into()))
    }
}
