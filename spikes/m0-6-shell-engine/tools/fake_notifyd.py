#!/usr/bin/env python3
"""Fake org.freedesktop.Notifications on the spike's private bus. Logs each
Notify call and, after 1 s, 'clicks' it (ActionInvoked 'default') to test
click-to-navigate."""
from gi.repository import Gio, GLib
XML = '''<node><interface name="org.freedesktop.Notifications">
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<method name="GetCapabilities"><arg type="as" direction="out"/></method>
<method name="GetServerInformation"><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/></method>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
<signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>'''
node = Gio.DBusNodeInfo.new_for_xml(XML); counter = [0]
def call(conn, sender, path, iface, method, params, inv):
    if method == 'Notify':
        app, _, icon, summary, body, actions, hints, _t = params.unpack()
        counter[0] += 1; nid = counter[0]
        print(f'NOTIFY id={nid} app={app!r} summary={summary!r} body={body!r} actions={actions}', flush=True)
        inv.return_value(GLib.Variant('(u)', (nid,)))
        if 'default' in actions:
            GLib.timeout_add(1000, lambda: (conn.emit_signal(sender, path, iface, 'ActionInvoked', GLib.Variant('(us)', (nid, 'default'))),
                                            conn.emit_signal(sender, path, iface, 'NotificationClosed', GLib.Variant('(uu)', (nid, 2))), print(f'CLICKED id={nid}', flush=True)) and False)
    elif method == 'GetCapabilities': inv.return_value(GLib.Variant('(as)', (['actions', 'body'],)))
    elif method == 'GetServerInformation': inv.return_value(GLib.Variant('(ssss)', ('fake', 'spike', '0', '1.2')))
    else: inv.return_value(None)
def acquired(conn, name):
    conn.register_object('/org/freedesktop/Notifications', node.interfaces[0], call)
    print('ready', flush=True)
Gio.bus_own_name(Gio.BusType.SESSION, 'org.freedesktop.Notifications', 0, acquired, None, None)
GLib.MainLoop().run()
