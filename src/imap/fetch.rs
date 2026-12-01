//! FETCH command.

use super::parser::{FetchAtt, Section, SectionSpec, SeqSet};
use super::session::{blocking, Outcome, Session};
use crate::mime::{self, Part};
use crate::store::{self, FlagOp};
use crate::wire::push_literal;

/// Return the header block filtered to (or excluding) the given fields.
fn filter_headers(block: &[u8], fields: &[String], include: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut keep = false;
    for line in block.split_inclusive(|&c| c == b'\n') {
        let trimmed = line.strip_suffix(b"\n").unwrap_or(line);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        if trimmed.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            if keep {
                out.extend_from_slice(line);
            }
            continue;
        }
        let name = match trimmed.iter().position(|&c| c == b':') {
            Some(i) => String::from_utf8_lossy(&trimmed[..i]).trim().to_ascii_uppercase(),
            None => String::new(),
        };
        let listed = fields.contains(&name);
        keep = listed == include && !name.is_empty();
        if keep {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// Bytes for a BODY[section] request.
fn section_bytes(data: &[u8], root: &Part, sec: &Section) -> Vec<u8> {
    // The entity whose header/text is meant.
    let (target, is_part): (Option<&Part>, bool) =
        if sec.part.is_empty() { (Some(root), false) } else { (root.find(&sec.part), true) };
    let Some(p) = target else { return Vec::new() };
    let header_text = |m: &Part, spec: &SectionSpec| -> Vec<u8> {
        let hdr = &data[m.start..m.body_start.min(data.len())];
        match spec {
            SectionSpec::Header => hdr.to_vec(),
            SectionSpec::Text => data[m.body_start.min(m.end)..m.end].to_vec(),
            SectionSpec::HeaderFields(f) => filter_headers(hdr, f, true),
            SectionSpec::HeaderFieldsNot(f) => filter_headers(hdr, f, false),
            _ => Vec::new(),
        }
    };
    match &sec.spec {
        SectionSpec::Full => {
            if is_part {
                data[p.body_start.min(p.end)..p.end].to_vec()
            } else {
                data.to_vec()
            }
        }
        SectionSpec::Mime => data[p.start..p.body_start.min(data.len())].to_vec(),
        spec => {
            if !is_part {
                header_text(p, spec)
            } else if let Some(m) = &p.message {
                header_text(m, spec)
            } else {
                Vec::new()
            }
        }
    }
}

fn needs_parse(atts: &[FetchAtt]) -> bool {
    atts.iter().any(|a| match a {
        FetchAtt::Section { section, .. } => !(section.part.is_empty() && section.spec == SectionSpec::Full),
        FetchAtt::Rfc822Header | FetchAtt::Rfc822Text => true,
        _ => false,
    })
}

impl Session {
    pub(crate) async fn fetch(
        &mut self,
        uid_mode: bool,
        set: &SeqSet,
        mut atts: Vec<FetchAtt>,
    ) -> anyhow::Result<Outcome> {
        let targets = match self.resolve(set, uid_mode) {
            Ok(t) => t,
            Err(e) => return Ok(Outcome::Bad(e)),
        };
        if uid_mode && !atts.contains(&FetchAtt::Uid) {
            atts.insert(0, FetchAtt::Uid);
        }
        let sel = self.sel.as_ref().unwrap();
        let mb = sel.mb.clone();
        let readonly = sel.readonly;
        let with_struct =
            atts.iter().any(|a| matches!(a, FetchAtt::Envelope | FetchAtt::BodyStructure | FetchAtt::Body));
        let need_file = atts.iter().any(|a| {
            matches!(a, FetchAtt::Rfc822 | FetchAtt::Rfc822Header | FetchAtt::Rfc822Text | FetchAtt::Section { .. })
        });
        let sets_seen = !readonly
            && atts
                .iter()
                .any(|a| matches!(a, FetchAtt::Rfc822 | FetchAtt::Rfc822Text | FetchAtt::Section { peek: false, .. }));
        let parse = needs_parse(&atts);
        let store = self.ctx.store.clone();

        for chunk in targets.chunks(500) {
            let uids: Vec<u32> = chunk.iter().map(|(_, u)| *u).collect();
            let mut rows = blocking(|| store.fetch_rows(mb.id, &uids, with_struct))?;
            if sets_seen {
                let unseen: Vec<u32> =
                    rows.iter().filter(|r| !store::has_flag(&r.flags, "\\Seen")).map(|r| r.uid).collect();
                if !unseen.is_empty() {
                    let updated = blocking(|| store.set_flags(mb.id, &unseen, FlagOp::Add, &["\\Seen".to_string()]))?;
                    for (u, f) in updated {
                        if let Some(r) = rows.iter_mut().find(|r| r.uid == u) {
                            r.flags = f;
                            // mark so FLAGS is included in the response
                            r.modseq = u64::MAX;
                        }
                    }
                }
            }
            let mut by_uid = std::collections::HashMap::with_capacity(rows.len());
            for r in rows {
                by_uid.insert(r.uid, r);
            }
            for (seq, uid) in chunk {
                let Some(row) = by_uid.get(uid) else { continue };
                let data = if need_file {
                    match blocking(|| store.read_message(&mb, &row.file)) {
                        Ok(d) => Some(d),
                        Err(e) => {
                            tracing::warn!("cannot read message uid {uid} in {}: {e}", mb.name);
                            None
                        }
                    }
                } else {
                    None
                };
                if need_file && data.is_none() {
                    continue;
                }
                let parsed = match (&data, parse) {
                    (Some(d), true) => Some(mime::parse(d)),
                    _ => None,
                };
                let mut out: Vec<u8> = Vec::with_capacity(512);
                out.extend_from_slice(format!("* {seq} FETCH (").as_bytes());
                let mut first = true;
                let mut sep = |out: &mut Vec<u8>| {
                    if !first {
                        out.push(b' ');
                    }
                    first = false;
                };
                let mut flags_sent = false;
                for att in &atts {
                    match att {
                        FetchAtt::Uid => {
                            sep(&mut out);
                            out.extend_from_slice(format!("UID {uid}").as_bytes());
                        }
                        FetchAtt::Flags => {
                            sep(&mut out);
                            out.extend_from_slice(format!("FLAGS ({})", row.flags.join(" ")).as_bytes());
                            flags_sent = true;
                        }
                        FetchAtt::InternalDate => {
                            sep(&mut out);
                            out.extend_from_slice(
                                format!("INTERNALDATE \"{}\"", crate::dates::format_imap_datetime(row.internal_date))
                                    .as_bytes(),
                            );
                        }
                        FetchAtt::Rfc822Size => {
                            sep(&mut out);
                            out.extend_from_slice(format!("RFC822.SIZE {}", row.size).as_bytes());
                        }
                        FetchAtt::Envelope => {
                            sep(&mut out);
                            out.extend_from_slice(b"ENVELOPE ");
                            match &row.envelope {
                                Some(e) => out.extend_from_slice(e),
                                None => {
                                    let d = blocking(|| store.read_message(&mb, &row.file)).unwrap_or_default();
                                    out.extend_from_slice(&mime::envelope(&mime::parse(&d)));
                                }
                            }
                        }
                        FetchAtt::BodyStructure | FetchAtt::Body => {
                            sep(&mut out);
                            let ext = matches!(att, FetchAtt::BodyStructure);
                            out.extend_from_slice(if ext { b"BODYSTRUCTURE " } else { b"BODY " });
                            let cached = if ext { &row.bodystructure } else { &row.body };
                            match cached {
                                Some(b) => out.extend_from_slice(b),
                                None => {
                                    let d = blocking(|| store.read_message(&mb, &row.file)).unwrap_or_default();
                                    out.extend_from_slice(&mime::body_structure(&mime::parse(&d), &d, ext));
                                }
                            }
                        }
                        FetchAtt::Rfc822 => {
                            sep(&mut out);
                            out.extend_from_slice(b"RFC822 ");
                            push_literal(&mut out, data.as_deref().unwrap_or_default());
                        }
                        FetchAtt::Rfc822Header => {
                            sep(&mut out);
                            out.extend_from_slice(b"RFC822.HEADER ");
                            let d = data.as_deref().unwrap_or_default();
                            let p = parsed.as_ref().unwrap();
                            push_literal(&mut out, &d[..p.body_start.min(d.len())]);
                        }
                        FetchAtt::Rfc822Text => {
                            sep(&mut out);
                            out.extend_from_slice(b"RFC822.TEXT ");
                            let d = data.as_deref().unwrap_or_default();
                            let p = parsed.as_ref().unwrap();
                            push_literal(&mut out, &d[p.body_start.min(d.len())..]);
                        }
                        FetchAtt::Section { section, partial, .. } => {
                            sep(&mut out);
                            let d = data.as_deref().unwrap_or_default();
                            let bytes: Vec<u8>;
                            let slice: &[u8] = if section.part.is_empty() && section.spec == SectionSpec::Full {
                                d
                            } else {
                                bytes = section_bytes(d, parsed.as_ref().unwrap(), section);
                                &bytes
                            };
                            out.extend_from_slice(format!("BODY[{}]", section.render()).as_bytes());
                            let slice = match partial {
                                Some((start, len)) => {
                                    out.extend_from_slice(format!("<{start}>").as_bytes());
                                    let s = (*start as usize).min(slice.len());
                                    let e = (s + *len as usize).min(slice.len());
                                    &slice[s..e]
                                }
                                None => slice,
                            };
                            out.push(b' ');
                            push_literal(&mut out, slice);
                        }
                    }
                }
                if !flags_sent && row.modseq == u64::MAX {
                    sep(&mut out);
                    out.extend_from_slice(format!("FLAGS ({})", row.flags.join(" ")).as_bytes());
                }
                out.extend_from_slice(b")\r\n");
                self.out.extend_from_slice(&out);
                self.maybe_flush().await?;
            }
        }
        // Our own \Seen updates were already reported inline.
        if sets_seen {
            if let Some(sel) = self.sel.as_mut() {
                if let Ok(Some(m)) = self.ctx.store.mailbox_by_id(sel.mb.id) {
                    // Only skip ahead if nothing else is pending.
                    let (exp, ch) = self.ctx.store.changes_since(sel.mb.id, sel.modseq)?;
                    let only_ours = exp.is_empty() && ch.iter().all(|(u, _)| targets.iter().any(|(_, t)| t == u));
                    if only_ours {
                        sel.modseq = m.highest_modseq;
                    }
                }
            }
        }
        Ok(Outcome::Ok("FETCH completed".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_filter() {
        let block = b"From: a\r\nSubject: hi\r\n there\r\nTo: b\r\n\r\n";
        let f = filter_headers(block, &["SUBJECT".into()], true);
        assert_eq!(f, b"Subject: hi\r\n there\r\n\r\n");
        let f = filter_headers(block, &["SUBJECT".into()], false);
        assert_eq!(f, b"From: a\r\nTo: b\r\n\r\n");
    }

    #[test]
    fn sections() {
        let m = b"Subject: x\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\npart one\r\n--b\r\nContent-Type: message/rfc822\r\n\r\nSubject: inner\r\n\r\ninner text\r\n--b--\r\n";
        let p = mime::parse(m);
        let s = |part: Vec<u32>, spec: SectionSpec| section_bytes(m, &p, &Section { part, spec });
        assert_eq!(s(vec![1], SectionSpec::Full), b"part one");
        assert_eq!(s(vec![1], SectionSpec::Mime), b"Content-Type: text/plain\r\n\r\n");
        assert_eq!(s(vec![2], SectionSpec::Header), b"Subject: inner\r\n\r\n");
        assert_eq!(s(vec![2], SectionSpec::Text), b"inner text");
        assert_eq!(s(vec![2, 1], SectionSpec::Full), b"inner text");
        assert!(s(vec![], SectionSpec::Text).starts_with(b"--b"));
        assert!(s(vec![9], SectionSpec::Full).is_empty());
    }
}
