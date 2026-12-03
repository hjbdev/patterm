#!/usr/bin/env python3
"""Evaluate JS (an async function body; `return` a value) in the spike shell."""
import socket, sys
js = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] != '-' else sys.stdin.read()
s = socket.socket(socket.AF_UNIX); s.connect('/tmp/m06-ctl.sock')
s.sendall((' '.join(js.splitlines()) + '\n').encode())
print(s.makefile().readline().strip())
