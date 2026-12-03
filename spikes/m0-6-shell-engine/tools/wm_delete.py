#!/usr/bin/env python3
"""Send WM_DELETE_WINDOW to an X window (what a window manager's close button does)."""
import ctypes, sys
x = ctypes.CDLL('libX11.so.6')
x.XOpenDisplay.restype = ctypes.c_void_p
x.XInternAtom.restype = ctypes.c_ulong
x.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
class Ev(ctypes.Structure):
    _fields_ = [('type', ctypes.c_int), ('serial', ctypes.c_ulong), ('send_event', ctypes.c_int), ('display', ctypes.c_void_p),
                ('window', ctypes.c_ulong), ('message_type', ctypes.c_ulong), ('format', ctypes.c_int), ('l', ctypes.c_long * 5), ('pad', ctypes.c_char * 64)]
d = x.XOpenDisplay(None); w = int(sys.argv[1])
e = Ev(type=33, window=w, message_type=x.XInternAtom(d, b'WM_PROTOCOLS', 0), format=32)
e.l[0] = x.XInternAtom(d, b'WM_DELETE_WINDOW', 0)
x.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long, ctypes.c_void_p]
x.XSendEvent(d, w, 0, 0, ctypes.byref(e)); x.XFlush.argtypes=[ctypes.c_void_p]; x.XFlush(d)
