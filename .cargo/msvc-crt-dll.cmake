# libjpeg-turbo's CMakeLists defaults MSVC builds to the static CRT (WITH_CRT_DLL=0), so its
# static libraries carry /DEFAULTLIB:LIBCMT. rust-lld cannot link those objects into this /MD
# Rust binary. Selecting the DLL CRT keeps libjpeg-turbo on the same run-time library as the
# rest of the build.
set(WITH_CRT_DLL 1 CACHE BOOL "Link libjpeg-turbo with the C run-time DLL" FORCE)
