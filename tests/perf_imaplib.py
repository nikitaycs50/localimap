#!/usr/bin/env python3
"""Rough performance check: bulk APPEND, client-style sync FETCHes, a big
attachment and bulk COPY/MOVE.

Usage: python3 tests/perf_imaplib.py <imap_port> <user> <password> [count]
"""
import imaplib
import os
import sys
import time

PORT, USER, PW = int(sys.argv[1]), sys.argv[2], sys.argv[3]
N = int(sys.argv[4]) if len(sys.argv) > 4 else 5000


def msg(i):
    return (
        f"From: Sender {i} <sender{i}@example.com>\r\n"
        f"To: you@example.org\r\n"
        f"Subject: Performance message number {i}\r\n"
        f"Date: Tue, 1 Mar 2022 10:{i % 60:02d}:00 +0000\r\n"
        f"Message-ID: <perf{i}@example.com>\r\n"
        f"Content-Type: text/plain; charset=utf-8\r\n\r\n"
        + ("Lorem ipsum dolor sit amet, consectetur adipiscing elit. " * 20)
        + f"\r\nunique-token-{i}\r\n"
    ).encode()


M = imaplib.IMAP4("127.0.0.1", PORT)
M.login(USER, PW)
try:
    M.delete("Perf")
except Exception:
    pass
M.create("Perf")

t = time.time()
for i in range(N):
    M.append("Perf", "(\\Seen)" if i % 3 else None, None, msg(i))
dt = time.time() - t
print(f"APPEND {N} messages: {dt:.2f}s ({N/dt:.0f} msg/s)")

M.select("Perf")
t = time.time()
typ, data = M.uid("FETCH", "1:*", "(UID FLAGS)")
print(f"UID FETCH 1:* (UID FLAGS): {time.time()-t:.3f}s, {len(data)} responses")

t = time.time()
typ, data = M.fetch("1:*", "(UID RFC822.SIZE FLAGS INTERNALDATE ENVELOPE BODYSTRUCTURE)")
print(f"FETCH 1:* (ENVELOPE BODYSTRUCTURE ...): {time.time()-t:.3f}s")

t = time.time()
typ, data = M.fetch("1:*", "(UID BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID)])")
print(f"FETCH 1:* (headers via literal): {time.time()-t:.3f}s")

t = time.time()
typ, data = M.uid("SEARCH", None, "UNSEEN")
print(f"SEARCH UNSEEN: {time.time()-t:.3f}s -> {len(data[0].split())} hits")

t = time.time()
typ, data = M.search(None, "BODY", f"unique-token-{N-1}")
print(f"SEARCH BODY (full scan): {time.time()-t:.3f}s -> {data[0].decode()}")

t = time.time()
typ, data = M.fetch("1:500", "(BODY.PEEK[])")
print(f"FETCH 500 full messages: {time.time()-t:.3f}s")

big = b"Subject: big\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64\r\n\r\n" + (
    __import__("base64").encodebytes(os.urandom(18 * 1024 * 1024)).replace(b"\n", b"\r\n")
)
t = time.time()
typ, data = M.append("Perf", None, None, big)
print(f"APPEND {len(big)/1e6:.1f} MB message: {time.time()-t:.3f}s")
M.select("Perf")
t = time.time()
typ, data = M.fetch(str(N + 1), "(BODY.PEEK[])")
ok = data[0][1] == big
print(f"FETCH big message: {time.time()-t:.3f}s, identical={ok}")

M.create("Perf2")
t = time.time()
typ, data = M.copy("1:*", "Perf2")
print(f"COPY {N+1} messages: {time.time()-t:.3f}s")
t = time.time()
typ, data = M._simple_command("MOVE", "1:*", "Trash")
print(f"MOVE {N+1} messages: {time.time()-t:.3f}s ({typ})")
M.select("Trash")
M.store("1:*", "+FLAGS.SILENT", "(\\Deleted)")
t = time.time()
M.expunge()
print(f"EXPUNGE: {time.time()-t:.3f}s")
M.select("INBOX")
for f in ("Perf", "Perf2"):
    M.select(f)
    M.store("1:*", "+FLAGS.SILENT", "(\\Deleted)")
    M.expunge()
    M.close()
    M.delete(f)
M.logout()
print("done")
