/* In-process adapter. Do not redirect stdio: the worker's pipes carry HTTP/2. */
#include <stdarg.h>
static void schema_error(const char *format, ...);
#define NETNEXUS_YANG_LIBRARY
#include "netnexus-libyang-schema.c"

struct nn_result {
    char *json;
    size_t json_len;
    char *diagnostics;
    size_t diagnostics_len;
};

#define MAX_DIAGNOSTIC_BYTES (2 * 1024 * 1024)
#define MAX_DIAGNOSTIC_FIELD_BYTES (16 * 1024)
#ifdef _MSC_VER
static __declspec(thread) struct json_buffer *diagnostics;
#else
static _Thread_local struct json_buffer *diagnostics;
#endif

/* libyang can quote an entire user-supplied value in a single message. Keep
 * that value from exhausting the exporter buffer while reporting an error. */
static void
diagnostic_field(struct json_buffer *buffer, const char *text)
{
    char truncated[MAX_DIAGNOSTIC_FIELD_BYTES + sizeof "..."];
    if (text && strlen(text) > MAX_DIAGNOSTIC_FIELD_BYTES) {
        size_t length = MAX_DIAGNOSTIC_FIELD_BYTES;
        while (length && ((unsigned char)text[length] & 0xc0) == 0x80) --length;
        memcpy(truncated, text, length);
        memcpy(truncated + length, "...", sizeof "...");
        text = truncated;
    }
    json_string(buffer, text);
}

static void
log_message(LY_LOG_LEVEL level, const char *message, const char *data_path, const char *schema_path, uint64_t line)
{
    struct json_buffer *buffer = diagnostics;
    size_t start;
    if (!buffer || level > LY_LLWRN || buffer->length >= MAX_DIAGNOSTIC_BYTES - 1) return;
    start = buffer->length;
    if (buffer->length > 1) json_raw(buffer, ",");
    json_raw(buffer, "{\"authoritative\":true,\"code\":\"LIBYANG\",\"severity\":");
    json_string(buffer, level == LY_LLERR ? "error" : "warning");
    json_raw(buffer, ",\"message\":"); diagnostic_field(buffer, message);
    json_raw(buffer, ",\"dataPath\":"); diagnostic_field(buffer, data_path);
    json_raw(buffer, ",\"schemaPath\":"); diagnostic_field(buffer, schema_path);
    json_raw(buffer, ",\"line\":"); json_size(buffer, (size_t)line);
    json_raw(buffer, "}");
    if (buffer->length >= MAX_DIAGNOSTIC_BYTES) buffer->length = start;
}

static void
schema_error(const char *format, ...)
{
    va_list args;
    char message[4096];
    va_start(args, format);
    vsnprintf(message, sizeof message, format, args);
    va_end(args);
    message[strcspn(message, "\n")] = '\0';
    log_message(LY_LLERR, message, NULL, NULL, 0);
}

/* Same parsing and operation validation as the pinned yanglint -I xml -t.
 * edit-config supports partial configuration and forbids state nodes. */
static int
validate_instance(struct ly_ctx *context, const char *kind, const char *xml)
{
    struct ly_in *input = NULL;
    struct lyd_node *tree = NULL, *op = NULL, *envelope = NULL;
    LY_ERR result;
    enum lyd_type type;
    if (ly_in_new_memory(xml, &input)) return EXIT_FAILURE;
    if (!strcmp(kind, "edit")) {
        result = lyd_parse_data(context, NULL, input, LYD_XML,
                LYD_PARSE_STRICT | LYD_PARSE_ONLY | LYD_PARSE_NO_STATE,
                LYD_VALIDATE_MULTI_ERROR, &tree);
    } else {
        if (!strcmp(kind, "rpc")) type = LYD_TYPE_RPC_YANG;
        else if (!strcmp(kind, "notif")) type = LYD_TYPE_NOTIF_YANG;
        else if (!strcmp(kind, "nc-rpc")) type = LYD_TYPE_RPC_NETCONF;
        else if (!strcmp(kind, "nc-notif")) type = LYD_TYPE_NOTIF_NETCONF;
        else {
            schema_error("Unsupported instance kind: %s", kind);
            ly_in_free(input, 0);
            return EXIT_FAILURE;
        }
        if (type == LYD_TYPE_RPC_NETCONF || type == LYD_TYPE_NOTIF_NETCONF) {
            result = lyd_parse_op(context, NULL, input, LYD_XML, type, LYD_PARSE_STRICT, &envelope, &op);
            tree = op;
            while (tree && lyd_parent(tree)) tree = lyd_parent(tree);
            type = type == LYD_TYPE_RPC_NETCONF ? LYD_TYPE_RPC_YANG : LYD_TYPE_NOTIF_YANG;
        } else {
            result = lyd_parse_op(context, NULL, input, LYD_XML, type, LYD_PARSE_STRICT, &tree, &op);
        }
        if (result == LY_SUCCESS) result = lyd_validate_op(tree, NULL, type, NULL);
    }
    lyd_free_all(envelope);
    lyd_free_all(tree);
    ly_in_free(input, 0);
    return result == LY_SUCCESS ? EXIT_SUCCESS : EXIT_FAILURE;
}

int
nn_yang_execute(int argc, const char *const *argv, const char *kind, const char *xml, struct nn_result *out)
{
    struct schema_request request = {0};
    struct json_buffer messages = {0};
    struct json_buffer *previous = diagnostics;
    ly_log_clb logger = ly_temp_log_clb(log_message);
    int result;
#ifdef _WIN32
    int mode = _configthreadlocale(_ENABLE_PER_THREAD_LOCALE);
    char *locale = _strdup(setlocale(LC_CTYPE, NULL));
    setlocale(LC_CTYPE, ".UTF8");
#endif
    diagnostics = &messages;
    json_raw(&messages, "[");
    if (kind && xml) {
        request.kind = kind;
        request.xml = xml;
        request.validate = validate_instance;
    }
    result = execute_schema(argc, argv, &request);
    json_raw(&messages, "]");
    ly_temp_log_clb(logger);
    diagnostics = previous;
#ifdef _WIN32
    if (locale) { setlocale(LC_CTYPE, locale); free(locale); }
    _configthreadlocale(mode);
#endif
    out->json = request.result.data;
    out->json_len = request.result.length;
    if (messages.failed) {
        free(messages.data);
        return EXIT_FAILURE;
    }
    out->diagnostics = messages.data;
    out->diagnostics_len = messages.length;
    return result;
}

void
nn_yang_free(struct nn_result *result)
{
    free(result->json);
    free(result->diagnostics);
}

int
nn_yang_contract(void)
{
    return EXPORT_SCHEMA_VERSION;
}
