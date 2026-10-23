//go:build linux

// A blocking task with Firecracker's launch arguments and inherited descriptors.
// It is only a fixture for process ownership and termination checks.
package main

import (
	"fmt"
	"io"
	"os"
	"os/exec"

	"golang.org/x/sys/unix"
)

func main() {
	if os.Getenv("EV_MICROVM_LOCK_OWNER") == "1" {
		if err := launch(); err != nil {
			_, _ = fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	fmt.Println("ready")
	_, _ = io.Copy(io.Discard, os.Stdin)
}

func launch() error {
	files := []*os.File{os.NewFile(3, "root"), os.NewFile(4, "data")}
	for _, file := range files {
		if err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
			return err
		}
	}
	cmd := exec.Command(os.Args[0], os.Args[1:]...)
	cmd.Env, cmd.ExtraFiles, cmd.Stdin = []string{"LANG=C"}, files, os.Stdin
	if err := cmd.Start(); err != nil {
		return err
	}
	fmt.Println(cmd.Process.Pid)
	return nil
}
