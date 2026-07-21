const HWTACACS_EVT_TYPES = {
    HWTACACS_EVT: 1
};

const HWTACACS_SUB_EVT_TYPES = {
    REQUEST_RECEIVED: 1,
    SERVER_STATUS: 2,
    HISTORY_CLEARED: 3,
    SESSION_UPDATED: 4
};

const HWTACACS_REQ_TYPES = {
    START_HWTACACS: 1,
    STOP_HWTACACS: 2,
    GET_REQUEST_LIST: 3,
    CLEAR_REQUEST_HISTORY: 4,
    GET_SESSION_LIST: 5
};

const HWTACACS_PACKET_TYPES = {
    AUTHENTICATION: 1,
    AUTHORIZATION: 2,
    ACCOUNTING: 3
};

const HWTACACS_FLAGS = {
    UNENCRYPTED: 0x01,
    SINGLE_CONNECT: 0x04
};

const HWTACACS_AUTHEN_ACTIONS = {
    LOGIN: 1,
    CHPASS: 2,
    SENDPASS: 3,
    SENDAUTH: 4
};

const HWTACACS_AUTHEN_TYPES = {
    ASCII: 1,
    PAP: 2,
    CHAP: 3,
    MSCHAP: 5,
    MSCHAPV2: 6
};

const HWTACACS_AUTHEN_SERVICES = {
    NONE: 0,
    LOGIN: 1,
    ENABLE: 2,
    PPP: 3,
    ARAP: 4,
    PT: 5,
    RCOMMAND: 6,
    X25: 7,
    NASI: 8,
    FWPROXY: 9
};

const HWTACACS_AUTHEN_STATUS = {
    PASS: 1,
    FAIL: 2,
    GETDATA: 3,
    GETUSER: 4,
    GETPASS: 5,
    RESTART: 6,
    ERROR: 7,
    FOLLOW: 0x21
};

const HWTACACS_AUTHOR_STATUS = {
    PASS_ADD: 1,
    PASS_REPL: 2,
    FAIL: 0x10,
    ERROR: 0x11,
    FOLLOW: 0x21
};

const HWTACACS_ACCT_FLAGS = {
    MORE: 0x01,
    START: 0x02,
    STOP: 0x04,
    WATCHDOG: 0x08
};

const HWTACACS_ACCT_STATUS = {
    SUCCESS: 1,
    ERROR: 2,
    FOLLOW: 0x21
};

const HWTACACS_REQUEST_STATUS = {
    ACCEPTED: 'accepted',
    REJECTED: 'rejected',
    PENDING: 'pending',
    ACCOUNTED: 'accounted',
    ERROR: 'error',
    IGNORED: 'ignored'
};

const DEFAULT_HWTACACS_CONFIG = {
    bindAddress: '0.0.0.0',
    bindAddress6: '::',
    port: 49,
    enableIpv6: true,
    sharedSecret: 'testing123',
    allowUnencrypted: false,
    rejectUnknownClients: false,
    maxHistory: 500,
    idleTimeoutMs: 120000,
    clients: [],
    users: [
        {
            username: 'demo',
            password: 'demo',
            enabled: true,
            privilegeLevel: 15,
            service: 'shell',
            permitCommands: ['.*'],
            denyCommands: [],
            authorizationArgs: ['priv-lvl=15']
        }
    ]
};

module.exports = {
    HWTACACS_EVT_TYPES,
    HWTACACS_SUB_EVT_TYPES,
    HWTACACS_REQ_TYPES,
    HWTACACS_PACKET_TYPES,
    HWTACACS_FLAGS,
    HWTACACS_AUTHEN_ACTIONS,
    HWTACACS_AUTHEN_TYPES,
    HWTACACS_AUTHEN_SERVICES,
    HWTACACS_AUTHEN_STATUS,
    HWTACACS_AUTHOR_STATUS,
    HWTACACS_ACCT_FLAGS,
    HWTACACS_ACCT_STATUS,
    HWTACACS_REQUEST_STATUS,
    DEFAULT_HWTACACS_CONFIG
};
