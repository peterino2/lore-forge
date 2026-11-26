# Maintainer tools and a runtime library search path for NixOS development.
# Normal Zig builds do not import this file.
import (builtins.fetchTarball {
  url = "https://github.com/NixOS/nixpkgs/archive/d6df3513510aa548c83868fd22bfddd0a8c0a0d4.tar.gz";
  sha256 = "0k16bbpgr4wnqwddzfb4j0vfaz6hwf48m8wy9qiaf8xw73s6r5mq";
}) { }
