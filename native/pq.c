// libpq borrows the parameter pointers for the duration of PQexecParams.
#if __has_include(<libpq-fe.h>)
#include <libpq-fe.h>
#elif defined(__APPLE__)
#include "/opt/homebrew/opt/libpq/include/libpq-fe.h"
#else
#include <postgresql/libpq-fe.h>
#endif
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdatomic.h>
#include <stdio.h>

PGresult *qtty_exec(PGconn *db, const char *sql, const char *data, size_t size, int count) {
    if (count < 0 || count > 65535) return NULL;
    const char **values = count ? calloc(count, sizeof(*values)) : NULL;
    if (count && !values) return NULL;
    for (int i = 0; i < count; ++i) {
        const char *end = memchr(data, 0, size);
        if (!end) { free(values); return NULL; }
        values[i] = data;
        size -= (size_t)(end + 1 - data);
        data = end + 1;
    }
    PGresult *res = PQexecParams(db, sql, count, NULL, values, NULL, NULL, 0);
    free(values);
    return res;
}

const char *qtty_option(PQconninfoOption *opts, const char *key) {
    for (; opts->keyword; ++opts)
        if (!strcmp(opts->keyword, key)) return opts->val;
    return NULL;
}

PQconninfoOption *qtty_url(const char *url) { return PQconninfoParse(url, NULL); }

// The window may interrupt the worker's current read, never a save.
static _Atomic(PGcancel *) current;
void qtty_read_start(PGconn *db) { atomic_store(&current, PQgetCancel(db)); }
void qtty_read_end(void) {
    PGcancel *token = atomic_exchange(&current, NULL);
    if (token) PQfreeCancel(token);
}
void qtty_cancel(void) {
    PGcancel *token = atomic_exchange(&current, NULL);
    if (!token) return;
    char error[256];
    PQcancel(token, error, sizeof(error));
    PQfreeCancel(token);
}

#ifdef __APPLE__
#include <Security/Security.h>
static CFMutableDictionaryRef key(const char *id) {
    CFMutableDictionaryRef query = CFDictionaryCreateMutable(NULL, 0,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFStringRef account = CFStringCreateWithCString(NULL, id, kCFStringEncodingUTF8);
    CFDictionarySetValue(query, kSecClass, kSecClassGenericPassword);
    CFDictionarySetValue(query, kSecAttrService, CFSTR("qtty"));
    CFDictionarySetValue(query, kSecAttrAccount, account);
    CFRelease(account);
    return query;
}
char *qtty_secret(const char *id) {
    CFMutableDictionaryRef query = key(id);
    CFDictionarySetValue(query, kSecReturnData, kCFBooleanTrue);
    CFTypeRef result = NULL;
    OSStatus status = SecItemCopyMatching(query, &result);
    CFRelease(query);
    if (status != errSecSuccess) return NULL;
    size_t n = CFDataGetLength(result);
    char *data = calloc(n + 1, 1);
    if (data) memcpy(data, CFDataGetBytePtr(result), n);
    CFRelease(result);
    return data;
}
int qtty_remember(const char *id, const char *password) {
    CFMutableDictionaryRef query = key(id);
    CFDataRef data = CFDataCreate(NULL, (const UInt8 *)password, strlen(password));
    CFMutableDictionaryRef attrs = CFDictionaryCreateMutable(NULL, 0,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFDictionarySetValue(attrs, kSecValueData, data);
    OSStatus status = SecItemUpdate(query, attrs);
    if (status == errSecItemNotFound) {
        CFDictionarySetValue(query, kSecValueData, data);
        status = SecItemAdd(query, NULL);
    }
    CFRelease(attrs);
    CFRelease(data);
    CFRelease(query);
    return status;
}
#elif defined(_WIN32)
#include <windows.h>
#include <wincred.h>

static WCHAR *wide(const char *text, int extra) {
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text, -1, NULL, 0);
    if (!n) return NULL;
    WCHAR *out = calloc(n + extra, sizeof(WCHAR));
    if (out) MultiByteToWideChar(CP_UTF8, 0, text, -1, out, n);
    return out;
}

char *qtty_secret(const char *id) {
    WCHAR *target = wide(id, 5);
    if (!target) return NULL;
    wcscat(target, L".qtty");
    PCREDENTIALW item;
    BOOL ok = CredReadW(target, CRED_TYPE_GENERIC, 0, &item);
    free(target);
    if (!ok) return NULL;
    int count = item->CredentialBlobSize / sizeof(WCHAR);
    const WCHAR *blob = (const WCHAR *)item->CredentialBlob;
    int n = WideCharToMultiByte(CP_UTF8, 0, blob, count, NULL, 0, NULL, NULL);
    char *result = calloc(n + 1, 1);
    if (result && n) WideCharToMultiByte(CP_UTF8, 0, blob, count, result, n, NULL, NULL);
    CredFree(item);
    return result;
}

int qtty_remember(const char *id, const char *password) {
    WCHAR *target = wide(id, 5), *user = wide(id, 0), *secret = wide(password, 0);
    BOOL ok = FALSE;
    if (target && user && secret) {
        wcscat(target, L".qtty");
        CREDENTIALW item = {0};
        item.Type = CRED_TYPE_GENERIC;
        item.TargetName = target;
        item.UserName = user;
        item.CredentialBlob = (LPBYTE)secret;
        item.CredentialBlobSize = (DWORD)(wcslen(secret) * sizeof(WCHAR));
        item.Persist = CRED_PERSIST_ENTERPRISE;
        ok = CredWriteW(&item, 0);
        SecureZeroMemory(secret, item.CredentialBlobSize);
    }
    free(target);
    free(user);
    free(secret);
    return ok ? 0 : -1;
}
#else
#include <libsecret/secret.h>

static const SecretSchema schema = {
    "dev.qtty.app", SECRET_SCHEMA_DONT_MATCH_NAME,
    { {"service", SECRET_SCHEMA_ATTRIBUTE_STRING}, {"username", SECRET_SCHEMA_ATTRIBUTE_STRING},
      {"target", SECRET_SCHEMA_ATTRIBUTE_STRING}, {NULL, 0} }
};

char *qtty_secret(const char *id) {
    char *p = secret_password_lookup_sync(&schema, NULL, NULL, "service", "qtty",
                                          "username", id, "target", "default", NULL);
    if (!p) return NULL;
    size_t n = strlen(p) + 1;
    char *copy = malloc(n);
    if (copy) memcpy(copy, p, n);
    secret_password_free(p);
    return copy;
}

int qtty_remember(const char *id, const char *password) {
    return secret_password_store_sync(&schema, SECRET_COLLECTION_DEFAULT, "qtty", password,
        NULL, NULL, "service", "qtty", "username", id, "target", "default", NULL) ? 0 : -1;
}
#endif

void qtty_forget(char *data) {
    size_t n = strlen(data);
    volatile char *p = data;
    while (n--) *p++ = 0;
    free(data);
}
