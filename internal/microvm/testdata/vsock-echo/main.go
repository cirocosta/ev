//go:build linux

// A deliberately blocking fixture for real virtio-vsock transport tests.
// This executable has no administration protocol or production guest service.
package main

import (
	"fmt"
	"io"
	"os"

	"golang.org/x/sys/unix"
)

func main() {
	if err := run(); err != nil {
		_, _ = fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() error {
	fd, err := unix.Socket(unix.AF_VSOCK, unix.SOCK_STREAM|unix.SOCK_CLOEXEC, 0)
	if err != nil {
		return err
	}
	defer func() { _ = unix.Close(fd) }()
	if err := unix.Bind(fd, &unix.SockaddrVM{CID: unix.VMADDR_CID_ANY, Port: 8000}); err != nil {
		return err
	}
	if err := unix.Listen(fd, 8); err != nil {
		return err
	}
	fmt.Println("EV_VSOCK_READY")
	for {
		conn, _, err := unix.Accept4(fd, unix.SOCK_CLOEXEC)
		if err != nil {
			return err
		}
		echo(conn)
	}
}

func echo(fd int) {
	f := os.NewFile(uintptr(fd), "vsock")
	defer func() { _ = f.Close() }()
	_, _ = io.WriteString(f, "guest-vsock\n")
	n, err := io.Copy(f, io.LimitReader(f, 1<<20))
	fmt.Printf("EV_VSOCK_ECHO bytes=%d error=%v\n", n, err)
}
