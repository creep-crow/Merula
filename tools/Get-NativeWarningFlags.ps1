# Shared strict warning flags for first-party C and C++20 native builds and tests.
# Vendored third-party translation units must be compiled separately without -Werror
# and third-party include directories must be passed via -isystem.
@('-Wall', '-Wextra', '-Werror')
