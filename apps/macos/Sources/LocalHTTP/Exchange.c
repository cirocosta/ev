#include "LocalHTTP.h"
#include <curl/curl.h>

// curl_easy_setopt is variadic and unavailable to Swift. Keep HTTP
// framing, chunk decoding and the local socket on the same easy handle.
struct exchange {
    CURL *curl;
    void *context;
    ev_receive receive;
    ev_cancelled cancelled;
};

static size_t consume(struct exchange *x, bool header, const char *data, size_t size) {
    long status = 0;
    curl_easy_getinfo(x->curl, CURLINFO_RESPONSE_CODE, &status);
    return x->receive(x->context, header, status, data, size) ? size : 0;
}

static size_t headers(char *data, size_t width, size_t count, void *context) {
    return consume(context, true, data, width * count);
}

static size_t content(char *data, size_t width, size_t count, void *context) {
    return consume(context, false, data, width * count);
}

static int progress(void *context, curl_off_t a, curl_off_t b, curl_off_t c, curl_off_t d) {
    struct exchange *x = context;
    return x->cancelled(x->context);
}

const char *ev_exchange(const char *socket_path, const char *url, const char *client_header,
                        const char *content_header, const char *conditional_header,
                        const char *method, const void *body, size_t size, bool stream,
                        void *context, ev_receive receive, ev_cancelled cancelled, long *status) {
    CURL *curl = curl_easy_init();
    if (!curl) return "Could not initialize HTTP";
    struct exchange x = {curl, context, receive, cancelled};
    struct curl_slist *list = NULL;
    const char *fields[] = {client_header, content_header, conditional_header, "Expect:"};
    CURLcode code = CURLE_OUT_OF_MEMORY;
    for (size_t i = 0; i < sizeof(fields) / sizeof(*fields); i++) {
        if (!fields[i]) continue;
        struct curl_slist *more = curl_slist_append(list, fields[i]);
        if (!more) goto done;
        list = more;
    }

    // abort on any option failure, in particular if Unix sockets aren't supported.
#define SET(key, value) do { code = curl_easy_setopt(curl, CURLOPT_##key, value); if (code) goto done; } while (0)
    SET(UNIX_SOCKET_PATH, socket_path);
    SET(PROXY, "");
    SET(URL, url);
    SET(NOSIGNAL, 1L);
    SET(CONNECTTIMEOUT, 5L);
    SET(TIMEOUT, stream ? 0L : 30L);
    SET(LOW_SPEED_TIME, 45L);
    SET(LOW_SPEED_LIMIT, 1L);
    SET(HTTPHEADER, list);
    SET(CUSTOMREQUEST, method);
    if (body && size) {
        SET(POSTFIELDSIZE_LARGE, (curl_off_t)size);
        SET(POSTFIELDS, body);
    }
    SET(HEADERFUNCTION, headers);
    SET(HEADERDATA, &x);
    SET(WRITEFUNCTION, content);
    SET(WRITEDATA, &x);
    SET(NOPROGRESS, 0L);
    SET(XFERINFOFUNCTION, progress);
    SET(XFERINFODATA, &x);
#undef SET
    code = curl_easy_perform(curl);
    curl_easy_getinfo(curl, CURLINFO_RESPONSE_CODE, status);

done:
    curl_easy_cleanup(curl);
    curl_slist_free_all(list);
    return code == CURLE_OK ? NULL : curl_easy_strerror(code);
}
