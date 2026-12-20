// RFC 1350: DATA, ACK and ERROR carry a 16-bit field after the opcode.
const OPCODE_BYTES = 2;
const HEADER_BYTES = OPCODE_BYTES + 2;
const TIMEOUT_SECONDS = { MIN: 1, MAX: 255 }; // RFC 2349

module.exports = { OPCODE_BYTES, HEADER_BYTES, TIMEOUT_SECONDS };
