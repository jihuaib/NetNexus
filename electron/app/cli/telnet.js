const TELNET = {
    IAC: 255,
    DO: 253,
    DONT: 254,
    WILL: 251,
    WONT: 252,
    SB: 250,
    SE: 240,
    ECHO: 1,
    SUPPRESS_GO_AHEAD: 3
};

const KEY = {
    NUL: 0,
    CTRL_C: 3,
    CTRL_D: 4,
    BACKSPACE: 8,
    TAB: 9,
    LF: 10,
    CR: 13,
    ESC: 27,
    SPACE: 32,
    HELP: 63,
    QUIT_UPPER: 81,
    QUIT_LOWER: 113,
    LAST_PRINTABLE: 126,
    DELETE: 127
};

const ANSI = {
    CSI: 91,
    UP: 65,
    DOWN: 66,
    RIGHT: 67,
    LEFT: 68,
    CLEAR_LINE: '\r\x1b[2K',
    CURSOR_RIGHT: '\x1b[C',
    CURSOR_LEFT: '\x1b[D',
    cursorBack: columns => `\x1b[${columns}D`
};

const DEFAULT_TERMINAL_LENGTH = 24;
const PAGING_DISABLED = 0;

function negotiationBuffer() {
    return Buffer.from([TELNET.IAC, TELNET.WILL, TELNET.ECHO, TELNET.IAC, TELNET.WILL, TELNET.SUPPRESS_GO_AHEAD]);
}

function toTelnetNewlines(text) {
    return String(text).replace(/(?<!\r)\n/gu, '\r\n');
}

module.exports = {
    TELNET,
    KEY,
    ANSI,
    DEFAULT_TERMINAL_LENGTH,
    PAGING_DISABLED,
    negotiationBuffer,
    toTelnetNewlines
};
