//! FTP control replies. Keep the exact wire text, including multiline FEAT framing.
//! Replies that include a path, size or endpoint use the corresponding status code.

pub(super) const FILE_STATUS: u16 = 213;
pub(super) const PASSIVE: u16 = 227;
pub(super) const EXTENDED_PASSIVE: u16 = 229;
pub(super) const PATHNAME: u16 = 257;

pub(super) const OPENING_DATA: &str = "150 Opening data connection";
pub(super) const NOOP: &str = "200 NOOP command successful";
pub(super) const UTF8_ENABLED: &str = "200 UTF8 set to ON";
pub(super) const ASCII_TYPE: &str = "200 Type set to ASCII";
pub(super) const BINARY_TYPE: &str = "200 Type set to binary";
pub(super) const PORT_ACCEPTED: &str = "200 Data port accepted";
pub(super) const FEATURES: &str =
    "211-Features:\r\n UTF8\r\n SIZE\r\n PASV\r\n EPSV\r\n EPRT\r\n TYPE A;I\r\n211 End";
pub(super) const SYSTEM_TYPE: &str = "215 UNIX Type: L8";
pub(super) const WELCOME: &str = "220 Welcome to the NetNexus FTP server";
pub(super) const GOODBYE: &str = "221 Goodbye";
pub(super) const TRANSFER_COMPLETE: &str = "226 Transfer complete";
pub(super) const LOGGED_IN: &str = "230 User logged in, proceed";
pub(super) const DIRECTORY_CHANGED: &str = "250 Directory changed";
pub(super) const DIRECTORY_REMOVED: &str = "250 Directory removed";
pub(super) const FILE_DELETED: &str = "250 File deleted";
pub(super) const PASSWORD_REQUIRED: &str = "331 Username OK, password required";
pub(super) const PASSIVE_FAILED: &str = "425 Cannot open passive connection";
pub(super) const NEED_DATA_ENDPOINT: &str = "425 Use PORT or PASV first";
pub(super) const CONNECTION_FAILED: &str = "425 Cannot open data connection";
pub(super) const TRANSFER_ABORTED: &str = "426 Transfer aborted";
pub(super) const LINE_TOO_LONG: &str = "500 Invalid or too long command";
pub(super) const EXPECTED_UTF8: &str = "501 Expected UTF-8";
pub(super) const INVALID_COMMAND: &str = "501 Invalid command";
pub(super) const INVALID_OPTION: &str = "501 Option not supported";
pub(super) const INVALID_ENDPOINT: &str = "501 Invalid data endpoint";
pub(super) const MISSING_PATH: &str = "501 Missing path";
pub(super) const NOT_IMPLEMENTED: &str = "502 Command not implemented";
pub(super) const INVALID_TYPE: &str = "504 Type not implemented";
pub(super) const USE_EPSV: &str = "522 Use EPSV with IPv6";
pub(super) const AUTH_FAILED: &str = "530 Authentication failed";
pub(super) const NOT_LOGGED_IN: &str = "530 Not logged in";
pub(super) const INVALID_PATH: &str = "550 Invalid path";
pub(super) const DIRECTORY_UNAVAILABLE: &str = "550 Directory not accessible";
pub(super) const FILE_UNAVAILABLE: &str = "550 File not accessible";
pub(super) const PATH_UNAVAILABLE: &str = "550 Path not accessible";
pub(super) const OPERATION_FAILED: &str = "550 Operation failed";
