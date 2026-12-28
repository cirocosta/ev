#pragma once
#include <stdbool.h>
#include <stddef.h>

// callbacks run synchronously on the calling thread.
typedef bool (*ev_receive)(void *context, bool header, long status, const char *bytes, size_t count);
typedef bool (*ev_cancelled)(void *context);

const char *ev_exchange(const char *socket_path, const char *url, const char *client_header,
                        const char *content_header, const char *conditional_header,
                        const char *method, const void *body, size_t size, bool stream,
                        void *context, ev_receive receive, ev_cancelled cancelled, long *status);
