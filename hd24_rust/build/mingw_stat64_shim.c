/*
 * Compatibility shim for the bundled FLTK Windows build.
 *
 * The prebuilt fltk-bundled archive references the POSIX name `stat64`,
 * but the mingw-w64 CRT only exports `_stat64`. Provide the alias so the
 * GNU Windows target links successfully without rebuilding FLTK.
 */
#include <sys/stat.h>

#undef stat64

int stat64(const char *path, struct _stat64 *buffer) {
    return _stat64(path, buffer);
}
