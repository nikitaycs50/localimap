#!/usr/bin/env python3
"""End-to-end protocol test for LocalIMAP using Python's imaplib/smtplib.

Usage: python3 tests/e2e_imaplib.py <imap_port> <user> <password> [imaps_port] [smtp_port]
Expects a running LocalIMAP server with the given account.
"""
import imaplib
import smtplib
import ssl
import sys
import time

PORT = int(sys.argv[1])
USER, PW = sys.argv[2], sys.argv[3]
IMAPS = int(sys.argv[4]) if len(sys.argv) > 4 else None
SMTP = int(sys.argv[5]) if len(sys.argv) > 5 else None

failures = 0


def check(cond, what):
    global failures
    print(("  ok   " if cond else "  FAIL ") + what)
    if not cond:
        failures += 1


def ok(resp):
    return resp[0] == "OK"


MSG1 = (
    b"From: \"Alice Example\" <alice@example.com>\r\n"
    b"To: bob@example.org\r\n"
    b"Subject: =?utf-8?Q?Gr=C3=BC=C3=9Fe?= from Alice\r\n"
    b"Date: Mon, 7 Feb 2022 21:52:25 -0800\r\n"
    b"Message-ID: <msg1@example.com>\r\n"
    b"MIME-Version: 1.0\r\n"
    b"Content-Type: multipart/mixed; boundary=\"BOUND\"\r\n"
    b"\r\n"
    b"--BOUND\r\n"
    b"Content-Type: text/plain; charset=utf-8\r\n"
    b"Content-Transfer-Encoding: quoted-printable\r\n"
    b"\r\n"
    b"Hello Bob, the secret word is pine=C3=A4pple.\r\n"
    b"--BOUND\r\n"
    b"Content-Type: application/pdf; name=\"doc.pdf\"\r\n"
    b"Content-Disposition: attachment; filename=\"doc.pdf\"\r\n"
    b"Content-Transfer-Encoding: base64\r\n"
    b"\r\n"
    b"JVBERi0xLjQK\r\n"
    b"--BOUND--\r\n"
)
MSG2 = b"From: carol@example.net\r\nTo: bob@example.org\r\nSubject: Second\r\nMessage-ID: <msg2@example.net>\r\n\r\nPlain body two\r\n"

print("== connect & capabilities")
M = imaplib.IMAP4("127.0.0.1", PORT)
caps = M.capabilities
for c in ("IMAP4REV1", "IDLE", "UIDPLUS", "MOVE", "SPECIAL-USE", "AUTH=PLAIN", "LITERAL+"):
    check(c in caps, f"capability {c}")
check("STARTTLS" in caps, "STARTTLS offered when TLS enabled")

print("== auth")
try:
    M.login(USER, "wrong-password")
    check(False, "bad password rejected")
except imaplib.IMAP4.error:
    check(True, "bad password rejected")
check(ok(M.login(USER, PW)), "login")

print("== list / create / rename / delete")
typ, data = M.list()
names = [d.decode() for d in data]
check(any('"INBOX"' in n for n in names), "INBOX listed")
check(any("\\Sent" in n and '"Sent"' in n for n in names), "Sent has \\Sent special-use")
check(ok(M.create("Projects/2024/Q1")), "create nested folder")
check(ok(M.create('"Entw&APw-rfe"')), "create non-ASCII folder (mUTF-7)")
typ, data = M.list('""', "Projects/%")
check(len(data) == 1 and b"Projects/2024" in data[0] and b"\\HasChildren" in data[0], "LIST with % wildcard + \\HasChildren")
check(ok(M.rename("Projects", "Work")), "rename parent folder")
typ, data = M.list('""', "Work/*")
check(b"Work/2024/Q1" in b" ".join(data), "children moved with renamed parent")
check(M.delete("Work")[0] == "NO", "delete folder with children refused")
check(ok(M.delete("Work/2024/Q1")), "delete leaf folder")
typ, data = M.list('""', '"Entw&APw-rfe"')
check(data[0] is not None and b"Entw&APw-rfe" in data[0], "mUTF-7 name round-trips")

print("== append")
typ, data = M.append("INBOX", "(\\Flagged)", imaplib.Time2Internaldate(time.time() - 86400), MSG1)
check(ok((typ, data)) and b"APPENDUID" in data[0], "append with APPENDUID")
typ, data = M.append("INBOX", None, None, MSG2)
check(ok((typ, data)), "append second message")
check(M.append("NoSuchFolder", None, None, MSG2)[1][0].startswith(b"[TRYCREATE]"), "append to missing folder -> TRYCREATE")

print("== select / status")
typ, data = M.select("INBOX")
check(ok((typ, data)) and data[0] == b"2", "select INBOX: 2 messages")
check(M.response("UIDVALIDITY")[1][0] is not None, "UIDVALIDITY reported")
typ, data = M.status("INBOX", "(MESSAGES UNSEEN UIDNEXT)")
check(b"MESSAGES 2" in data[0] and b"UNSEEN 2" in data[0] and b"UIDNEXT 3" in data[0], "STATUS values")

print("== fetch")
typ, data = M.fetch("1", "(FLAGS RFC822.SIZE ENVELOPE BODYSTRUCTURE INTERNALDATE)")
blob = data[0] if isinstance(data[0], bytes) else data[0][0]
flat = b" ".join(x if isinstance(x, bytes) else b" ".join(x) for x in data)
check(b"\\Flagged" in flat, "FLAGS")
check(b'"Alice Example" NIL "alice" "example.com"' in flat, "ENVELOPE from address")
check(b'"APPLICATION" "PDF"' in flat and b'"MIXED"' in flat, "BODYSTRUCTURE multipart")
check(b'("ATTACHMENT" ("FILENAME" "doc.pdf"))' in flat, "BODYSTRUCTURE disposition")
typ, data = M.fetch("1", "(BODY.PEEK[1])")
check(data[0][1] == b"Hello Bob, the secret word is pine=C3=A4pple.", "BODY.PEEK[1] section")
typ, data = M.fetch("1", "(BODY.PEEK[2.MIME])")
check(data[0][1].startswith(b"Content-Type: application/pdf"), "BODY[2.MIME]")
typ, data = M.fetch("1", "(BODY.PEEK[HEADER.FIELDS (SUBJECT FROM)])")
check(data[0][1].startswith(b"From:") and b"Subject:" in data[0][1] and b"To:" not in data[0][1], "HEADER.FIELDS")
typ, data = M.fetch("1", "(BODY.PEEK[]<0.10>)")
check(data[0][1] == MSG1[:10] and b"<0>" in data[0][0], "partial fetch")
typ, data = M.fetch("1", "(FLAGS)")
check(b"\\Seen" not in data[0], "PEEK does not set \\Seen")
typ, data = M.fetch("1", "(RFC822)")
check(data[0][1] == MSG1, "RFC822 returns exact bytes")
typ, data = M.fetch("1", "(FLAGS)")
check(b"\\Seen" in data[0], "non-PEEK fetch sets \\Seen")
typ, data = M.uid("FETCH", "1:*", "(UID FLAGS)")
check(len([d for d in data if d]) == 2 and b"UID 1" in data[0], "UID FETCH 1:*")

print("== store")
typ, data = M.store("2", "+FLAGS", "(\\Answered $Important)")
check(b"\\Answered" in data[0] and b"$Important" in data[0], "STORE +FLAGS with keyword")
typ, data = M.store("2", "-FLAGS", "($Important)")
check(b"$Important" not in data[0], "STORE -FLAGS")

print("== search")
def search(*crit):
    typ, data = M.search(None, *crit)
    return data[0].split()
check(search("ALL") == [b"1", b"2"], "SEARCH ALL")
check(search("FROM", "alice") == [b"1"], "SEARCH FROM")
M.literal = "Grüße".encode()
typ, data = M.search("UTF-8", "SUBJECT")
check(data[0].split() == [b"1"], "SEARCH CHARSET UTF-8 SUBJECT with encoded-word header")
M.literal = "pineäpple".encode()
typ, data = M.search("UTF-8", "BODY")
check(data[0].split() == [b"1"], "SEARCH BODY decodes quoted-printable")
check(search("UNSEEN") == [b"2"], "SEARCH UNSEEN")
check(search("FLAGGED", "SEEN") == [b"1"], "SEARCH FLAGGED SEEN")
check(search("OR", "FROM", "carol", "FROM", "alice") == [b"1", b"2"], "SEARCH OR")
check(search("NOT", "FROM", "carol") == [b"1"], "SEARCH NOT")
check(search("SENTBEFORE", "1-Jan-2023") == [b"1"], "SEARCH SENTBEFORE (Date header)")
check(search("LARGER", "300") == [b"1"], "SEARCH LARGER")
typ, data = M.uid("SEARCH", None, "UID", "2")
check(data[0].split() == [b"2"], "UID SEARCH UID")

print("== copy / move / expunge")
typ, data = M.copy("1", "Archive")
check(ok((typ, data)) and b"COPYUID" in data[0], "COPY with COPYUID")
typ, data = M._simple_command("MOVE", "2", "Trash")
check(typ == "OK", "MOVE")
check(M.select("INBOX")[1][0] == b"1", "INBOX has 1 message after move")
check(M.select("Trash")[1][0] == b"1", "Trash has the moved message")
M.store("1", "+FLAGS", "(\\Deleted)")
typ, data = M.expunge()
check(data == [b"1"], "EXPUNGE reports sequence 1")
check(M.select("Trash")[1][0] == b"0", "Trash empty after expunge")
check(M.select("Archive")[1][0] == b"1", "Archive has the copy")
typ, data = M.fetch("1", "(BODY.PEEK[1])")
check(data[0][1].startswith(b"Hello Bob"), "copied message content intact")

print("== concurrent sessions see changes (EXISTS / EXPUNGE)")
M2 = imaplib.IMAP4("127.0.0.1", PORT)
M2.login(USER, PW)
M2.select("Archive")
M.append("Archive", None, None, MSG2)
typ, data = M2.noop()
check(b"2" in (M2.untagged_responses.get("EXISTS") or [b""])[-1], "other session gets EXISTS")
M.select("Archive")
M.store("2", "+FLAGS", "(\\Deleted)")
M.expunge()
M2.noop()
check(M2.untagged_responses.get("EXPUNGE") is not None, "other session gets EXPUNGE")

print("== IDLE")
M2.select("INBOX")
tag = M2._new_tag().decode()
M2.send(f"{tag} IDLE\r\n".encode())
line = M2.readline()
check(line.startswith(b"+"), "IDLE continuation")
M.append("INBOX", None, None, MSG2)
M2.sock.settimeout(5)
line = M2.readline()
check(b"EXISTS" in line, f"IDLE pushes EXISTS ({line.strip().decode()})")
M2.send(b"DONE\r\n")
while True:
    l = M2.readline()
    if l.startswith(tag.encode()):
        check(b"OK" in l, "IDLE terminated OK")
        break
M2.logout()

print("== LOGOUT")
M.logout()

if IMAPS:
    print("== IMAPS (implicit TLS) & STARTTLS")
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    S = imaplib.IMAP4_SSL("127.0.0.1", IMAPS, ssl_context=ctx)
    check(ok(S.login(USER, PW)), "login over implicit TLS")
    check(S.select("INBOX")[0] == "OK", "select over TLS")
    S.logout()
    T = imaplib.IMAP4("127.0.0.1", PORT)
    T.starttls(ssl_context=ctx)
    check(ok(T.login(USER, PW)), "login after STARTTLS")
    T.logout()

if SMTP:
    print("== SMTP sink")
    s = smtplib.SMTP("127.0.0.1", SMTP)
    s.ehlo()
    s.login(USER, PW)
    s.sendmail("bob@example.org", ["someone@example.com"], b"From: bob@example.org\r\nTo: someone@example.com\r\nSubject: sink test\r\n\r\nhi\r\n")
    s.quit()
    check(True, "SMTP accepted a message (no Message-ID -> stored in Sent immediately)")
    time.sleep(1.0)
    C = imaplib.IMAP4("127.0.0.1", PORT)
    C.login(USER, PW)
    C.select("Sent")
    typ, data = C.search(None, "SUBJECT", '"sink test"')
    check(data[0] != b"", "message filed into Sent")
    C.logout()

print()
if failures:
    print(f"FAILED: {failures} check(s)")
    sys.exit(1)
print("ALL CHECKS PASSED")
