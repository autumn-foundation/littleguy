/* PROSPECT APPARATUS. musl declares syscall without noexcept, and numkong
 * 7.8.7 declares it with noexcept (it assumes glibc). In C++ hide the musl
 * name, so the numkong declaration is the only one. */
#ifdef __cplusplus
#define syscall lg_assay_musl_syscall
#include_next <unistd.h>
#undef syscall
#else
#include_next <unistd.h>
#endif
