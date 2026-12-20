#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>

static int larp_pso_filter(EXCEPTION_POINTERS *ep, uint32_t *out_code) {
    DWORD code = (ep && ep->ExceptionRecord) ? ep->ExceptionRecord->ExceptionCode : 0;
    if (code == EXCEPTION_ACCESS_VIOLATION ||
        code == EXCEPTION_ILLEGAL_INSTRUCTION ||
        code == 0xE06D7363u) {
        if (out_code) {
            *out_code = (uint32_t)code;
        }
        return EXCEPTION_EXECUTE_HANDLER;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

int32_t larp_seh_create_pso(int32_t (*fn)(void *), void *ctx, uint32_t *out_code) {
    if (out_code) {
        *out_code = 0;
    }
    __try {
        return fn(ctx);
    } __except (larp_pso_filter(GetExceptionInformation(), out_code)) {
        return (int32_t)0x80004005L; /* E_FAIL */
    }
}
#endif
