//! RADIUS assignments and the names shown by the packet inspector.
macro_rules! dictionary {
    ($lookup:ident, $prefix:literal, $($name:ident = $value:literal),+ $(,)?) => {
        $(pub const $name: u8 = $value;)+
        pub fn $lookup(value: u8) -> String {
            match value {
                $($name => stringify!($name).into(),)+
                _ => format!(concat!($prefix, "-{}"), value),
            }
        }
    };
}

dictionary!(
    code_name,
    "Code",
    ACCESS_REQUEST = 1,
    ACCESS_ACCEPT = 2,
    ACCESS_REJECT = 3,
    ACCOUNTING_REQUEST = 4,
    ACCOUNTING_RESPONSE = 5,
    ACCESS_CHALLENGE = 11,
    DISCONNECT_REQUEST = 40,
    DISCONNECT_ACK = 41,
    DISCONNECT_NAK = 42,
    COA_REQUEST = 43,
    COA_ACK = 44,
    COA_NAK = 45,
);

dictionary!(
    attribute_name,
    "Attribute",
    USER_NAME = 1,
    USER_PASSWORD = 2,
    CHAP_PASSWORD = 3,
    NAS_IP_ADDRESS = 4,
    NAS_PORT = 5,
    SERVICE_TYPE = 6,
    FRAMED_PROTOCOL = 7,
    FRAMED_IP_ADDRESS = 8,
    FRAMED_IP_NETMASK = 9,
    FILTER_ID = 11,
    FRAMED_MTU = 12,
    REPLY_MESSAGE = 18,
    STATE = 24,
    CLASS = 25,
    VENDOR_SPECIFIC = 26,
    SESSION_TIMEOUT = 27,
    IDLE_TIMEOUT = 28,
    CALLED_STATION_ID = 30,
    CALLING_STATION_ID = 31,
    NAS_IDENTIFIER = 32,
    PROXY_STATE = 33,
    ACCT_STATUS_TYPE = 40,
    ACCT_DELAY_TIME = 41,
    ACCT_INPUT_OCTETS = 42,
    ACCT_OUTPUT_OCTETS = 43,
    ACCT_SESSION_ID = 44,
    ACCT_AUTHENTIC = 45,
    ACCT_SESSION_TIME = 46,
    ACCT_INPUT_PACKETS = 47,
    ACCT_OUTPUT_PACKETS = 48,
    ACCT_TERMINATE_CAUSE = 49,
    ACCT_MULTI_SESSION_ID = 50,
    ACCT_LINK_COUNT = 51,
    EVENT_TIMESTAMP = 55,
    CHAP_CHALLENGE = 60,
    NAS_PORT_TYPE = 61,
    TUNNEL_PASSWORD = 69,
    EAP_MESSAGE = 79,
    MESSAGE_AUTHENTICATOR = 80,
    NAS_PORT_ID = 87,
    CHARGEABLE_USER_IDENTITY = 89,
    NAS_IPV6_ADDRESS = 95,
    FRAMED_INTERFACE_ID = 96,
    FRAMED_IPV6_PREFIX = 97,
    ERROR_CAUSE = 101,
);

pub const SERVICE_AUTHORIZE_ONLY: u32 = 17;
pub const ACCT_START: u32 = 1;
pub const ACCT_STOP: u32 = 2;
pub const ACCT_INTERIM: u32 = 3;
pub const ACCT_ON: u32 = 7;
pub const ACCT_OFF: u32 = 8;

pub const UNSUPPORTED_ATTRIBUTE: u32 = 401;
pub const MISSING_ATTRIBUTE: u32 = 402;
pub const UNSUPPORTED_SERVICE: u32 = 405;
pub const SESSION_NOT_FOUND: u32 = 503;
pub const RESOURCES_UNAVAILABLE: u32 = 506;
