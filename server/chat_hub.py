"""Native CHAT messages (C/S 450) routed between authenticated CHAT sockets.

Wire schema: sixcube.protocol.ChatMessage.ChatMessage and ShareTypes.ChatContents
in TankLib.dat. S3500 is ChatErrorInfo (errNo, errDesc), the same message the
CHAT bind confirmation uses with ECE_AUTH_OK.

The server owns identity: sender fields always come from the bound profile,
never from the client. Recipients come from the shared RoomHub (room and camp),
the Guild tables, or the online CHAT sockets.
"""
import queue
import struct
import threading
import time

import storage
import guilds
from characters import pstr, read_string
from multiplayer_rooms import HUB

MSG_CHAT = 450
MSG_CHAT_ERROR = 3500

PRIVATE, NORMAL, TEAM, ROOM, ROOM_CAMP, SCENE, SCENE_CAMP, WORLD = (1 << i for i in range(8))
GUILD, GLOBAL = 1 << 10, 1 << 11
EVERYONE = frozenset((NORMAL, WORLD, GLOBAL))
CAMP_ONLY = frozenset((TEAM, ROOM_CAMP, SCENE_CAMP))
IN_ROOM = frozenset((TEAM, ROOM, ROOM_CAMP, SCENE, SCENE_CAMP))
CHANNELS = EVERYONE | IN_ROOM | frozenset((PRIVATE, GUILD))

ECE_UNSPECIFIC, ECE_PRIVATE_NO_PLAYER = 0, 4
MAX_CONTENT = 120  # Characters. The native input box limits a line to about this.
MIN_INTERVAL = 0.5  # Seconds between two messages from one profile.

_peers = {}
_last_sent = {}
_guard = threading.Lock()


class ChatError(ValueError):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def decode(body):
    """Parse ChatMessage.writeToStream; raise ValueError on any other shape."""
    channel, sender_vip, gm, receiver_vip, sender_oid = struct.unpack_from('<iBBBI', body)
    pos = 11
    sender_uuid, pos = read_string(body, pos)
    sender, pos = read_string(body, pos)
    sender_gid, receiver_oid = struct.unpack_from('<II', body, pos)
    pos += 8
    receiver_uuid, pos = read_string(body, pos)
    receiver, pos = read_string(body, pos)
    content, pos = read_string(body, pos)
    params, pos = read_string(body, pos)
    client_time, chat_time = struct.unpack_from('<qq', body, pos)
    if pos + 16 != len(body):
        raise ValueError('C450 length')
    if channel not in CHANNELS:
        raise ValueError('C450 channel')
    if not content.strip() or len(content) > MAX_CONTENT:
        raise ValueError('C450 content length')
    if channel == PRIVATE and not receiver.strip():
        raise ValueError('C450 private receiver')
    return dict(channel=channel, sender_vip=sender_vip, gm=gm, receiver_vip=receiver_vip,
                sender_oid=sender_oid, sender_uuid=sender_uuid, sender=sender, sender_gid=sender_gid,
                receiver_oid=receiver_oid, receiver_uuid=receiver_uuid, receiver=receiver,
                content=content, params=params, client_time=client_time, chat_time=chat_time)


def encode(m):
    return (struct.pack('<iBBBI', m['channel'], m['sender_vip'], m['gm'], m['receiver_vip'], m['sender_oid'])
            + pstr(m['sender_uuid']) + pstr(m['sender'])
            + struct.pack('<II', m['sender_gid'], m['receiver_oid'])
            + pstr(m['receiver_uuid']) + pstr(m['receiver']) + pstr(m['content']) + pstr(m['params'])
            + struct.pack('<qq', m['client_time'], m['chat_time']))


def error_body(code, message):
    return struct.pack('<i', code) + pstr(message)


def register(profile):
    inbox = queue.SimpleQueue()
    with _guard:
        _peers[profile] = inbox
    return inbox


def unregister(profile, inbox):
    with _guard:
        if _peers.get(profile) is inbox:
            del _peers[profile]


def _online():
    with _guard:
        return dict(_peers)


def _room_recipients(profile, channel):
    room = HUB.room_for(profile)
    if room is None:
        return {profile}  # A local bot room or solo battle has no other human.
    members = room['members']
    camp = next((m['camp'] for m in members if m['profile_id'] == profile), None)
    return {m['profile_id'] for m in members
            if channel not in CAMP_ONLY or m['camp'] == camp} | {profile}


def _recipients(db, profile, m, online):
    channel = m['channel']
    if channel in EVERYONE:
        return set(online) | {profile}
    if channel in IN_ROOM:
        return _room_recipients(profile, channel)
    if channel == GUILD:
        member = guilds.member(db, profile)
        if member is None or not member.get('guild'):
            raise ChatError(ECE_UNSPECIFIC, 'Bạn chưa tham gia Guild.')
        return {row['profile'] for row in guilds.members(db, member['guild'])} | {profile}
    # PRIVATE: the receiver is named by character name or UUID.
    try:
        target = guilds.find_character(db, m['receiver'].strip())
    except ValueError:
        target = None
    if target is None or target not in online:
        raise ChatError(ECE_PRIVATE_NO_PLAYER, 'Người chơi không trực tuyến.')
    state = guilds.state_for(db, target)
    m.update(receiver_oid=target, receiver_uuid=state['char_uuid'], receiver=state['name'],
             receiver_vip=state.get('vip_level', 0))
    return {target, profile}


def route(profile, body, *, now=None):
    """Send one client C450 to its recipients. Return an error body or None."""
    now = time.monotonic() if now is None else now
    try:
        m = decode(body)
    except (ValueError, UnicodeError, struct.error):
        return error_body(ECE_UNSPECIFIC, 'Tin nhắn không hợp lệ.')
    with _guard:
        if now - _last_sent.get(profile, -MIN_INTERVAL) < MIN_INTERVAL:
            return error_body(ECE_UNSPECIFIC, 'Bạn gửi tin quá nhanh.')
        _last_sent[profile] = now
    online = _online()
    try:
        with storage.connection() as db:
            sender = guilds.state_for(db, profile)
            m.update(sender_oid=profile, sender_gid=profile, sender_uuid=sender['char_uuid'],
                     sender=sender['name'], sender_vip=sender.get('vip_level', 0), gm=0,
                     content=m['content'].strip(), chat_time=int(time.time() * 1000))
            if m['channel'] != PRIVATE:
                m.update(receiver_oid=0, receiver_uuid='', receiver='', receiver_vip=0)
            recipients = _recipients(db, profile, m, online)
    except ChatError as exc:
        return error_body(exc.code, str(exc))
    packet = [(MSG_CHAT, encode(m))]
    for target in recipients:
        inbox = online.get(target)
        if inbox is not None:
            inbox.put(packet)
    return None
