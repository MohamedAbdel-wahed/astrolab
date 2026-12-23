# Sourced by the check scripts. The Go release our own builds and tests of adapters/go use: the
# oldest one whose standard library has no known vulnerability that the adapter reaches. Go
# downloads it into its module cache; the installed Go is not changed. adapters/go/go.mod names no
# toolchain (decision A20). An outer GOTOOLCHAIN wins, but for "local", which would keep the
# installed release, and "auto", Go's default.
case ${GOTOOLCHAIN:-auto} in auto|local) export GOTOOLCHAIN=go1.27.5 ;; esac
