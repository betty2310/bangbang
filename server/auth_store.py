"""Existing local web login semantics, persisted transactionally in SQLite."""
import hashlib
import secrets
import time
from storage import connection
from account_lifecycle import account_lock, blocked, valid_user


# A browser session slides forward on use, so a player who returns within a
# week resumes without typing the password again.  Login tokens minted for one
# native AUTH handshake live only for TOKEN_LIFETIME.
SESSION_LIFETIME = 7*24*3600
TOKEN_LIFETIME = 300


def hash_pw(password, salt):
    return hashlib.sha256((salt+password).encode('utf-8')).hexdigest()


class Store:
    def __init__(self, path=None):
        self.path = path

    def _mint(self, db, username, lifetime=SESSION_LIFETIME):
        if not valid_user(db, username):
            return None, None
        token,cookie = secrets.token_hex(16),secrets.token_hex(16)
        now = time.time()
        db.execute('DELETE FROM sessions WHERE exp<?',(now,))
        # A login row holds the browser cookie, so it starts with the session
        # lifetime; a 5-minute start logged idle players out.
        db.execute('INSERT INTO sessions VALUES (?,?,?,?)',(token,username,cookie,now+lifetime))
        return token,cookie

    def login(self, username, password):
        """Sign in to an existing account.  Players cannot register here:
        only the local administrator creates accounts (web buff)."""
        username = username.strip()
        # Explicit local test account requested by the owner. It still has a
        # stored salted password and follows the same session/identity checks.
        local_test = username == '1' and len(password) >= 1
        if not local_test and (not 3<=len(username)<=32 or len(password)<6):
            return {'success':False,'message':'Sai tài khoản hoặc mật khẩu.'}
        with account_lock(username, self.path), connection(self.path,write=True) as db:
            if blocked(db, username):
                return {'success':False,'message':'Tài khoản đã bị khóa. Liên hệ quản trị viên.'}
            user = db.execute('SELECT salt,pw FROM users WHERE username=?',(username,)).fetchone()
            # One message for an unknown name and a wrong password, so the form
            # does not reveal which account names exist.
            if user is None or not secrets.compare_digest(user['pw'], hash_pw(password,user['salt'])):
                return {'success':False,'message':'Sai tài khoản hoặc mật khẩu.'}
            token,cookie = self._mint(db,username)
        return dict(success=True,username=username,loginToken=token,cookie=cookie)

    def _session(self, field, value, lifetime, expected_username=None):
        if not value:
            return None
        # Resolve the username first, then re-read under the same account lock
        # as resets/deletion.  Never revive a session revoked between the reads.
        with connection(self.path) as db:
            candidate = db.execute(f'SELECT username FROM sessions WHERE {field}=? LIMIT 1', (value,)).fetchone()
        if candidate is None or expected_username is not None and candidate['username'] != expected_username:
            return None
        with account_lock(candidate['username'], self.path), connection(self.path,write=True) as db:
            row = db.execute(f'SELECT * FROM sessions WHERE {field}=? AND exp>=? LIMIT 1',
                             (value,time.time())).fetchone()
            if row is None or not valid_user(db, row['username']):
                return None
            # A token use must never shorten a longer cookie lifetime.
            exp = max(row['exp'], time.time()+lifetime)
            db.execute('UPDATE sessions SET exp=? WHERE token=?',(exp,row['token']))
            return dict(username=row['username'],cookie=row['cookie'],exp=exp)

    def session_from_token(self, token, expected_username=None):
        return self._session('token',token,TOKEN_LIFETIME,expected_username)

    def session_from_cookie(self, cookie):
        return self._session('cookie',cookie,SESSION_LIFETIME)

    def mint_flash_token(self, username):
        with account_lock(username, self.path), connection(self.path,write=True) as db:
            return self._mint(db,username)[0]

    def refresh_from_cookie(self, cookie):
        """Revalidate the source cookie and mint AUTH atomically with resets.

        A prior session_from_cookie result is not an authorization to mint:
        an administrator may have reset the password since that lookup.
        """
        if not cookie:
            return None
        with connection(self.path) as db:
            candidate = db.execute('SELECT username FROM sessions WHERE cookie=? LIMIT 1', (cookie,)).fetchone()
        if candidate is None:
            return None
        with account_lock(candidate['username'], self.path), connection(self.path,write=True) as db:
            row = db.execute('SELECT username,token FROM sessions WHERE cookie=? AND exp>=? LIMIT 1',
                             (cookie,time.time())).fetchone()
            if row is None or not valid_user(db,row['username']):
                return None
            db.execute('UPDATE sessions SET exp=MAX(exp,?) WHERE token=?', (time.time()+SESSION_LIFETIME,row['token']))
            # This row's cookie never reaches the browser; it carries only a
            # one-use AUTH token.
            token = self._mint(db,row['username'],TOKEN_LIFETIME)[0]
            return dict(success=True,username=row['username'],loginToken=token) if token else None

    def logout_cookie(self, cookie):
        if cookie:
            with connection(self.path,write=True) as db:
                db.execute('DELETE FROM sessions WHERE cookie=?',(cookie,))
