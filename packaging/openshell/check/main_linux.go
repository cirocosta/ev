// Command check refuses to start ev when process-group cancellation is unavailable.
package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"syscall"
	"time"
)

func main() {
	if len(os.Args) == 2 && os.Args[1] == "--child" {
		time.Sleep(10 * time.Second)
		return
	}
	if err := check(); err != nil {
		_, _ = fmt.Fprintf(
			os.Stderr,
			"ev: incompatible sandbox: %v; ev requires process-group signals for shell, Git, MCP, and browser cleanup; see docs/openshell.md\n",
			err,
		)
		os.Exit(2)
	}
	fmt.Println("ev: process-group signal checks passed")
}

func check() error {
	exe, err := os.Executable()
	if err != nil {
		return err
	}
	for _, signal := range []syscall.Signal{syscall.SIGTERM, syscall.SIGKILL} {
		if err := checkSignal(exe, signal); err != nil {
			return err
		}
	}
	return nil
}

func checkSignal(exe string, signal syscall.Signal) error {
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, exe, "--child")
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	if err := cmd.Start(); err != nil {
		return err
	}
	pgid := cmd.Process.Pid
	if err := syscall.Kill(-pgid, 0); err != nil {
		reap(cmd)
		return fmt.Errorf("probe process group: %w", err)
	}
	if err := syscall.Kill(-pgid, signal); err != nil {
		reap(cmd)
		return fmt.Errorf("signal process group with %s: %w", signal, err)
	}
	err := cmd.Wait()
	if ctx.Err() != nil {
		return fmt.Errorf(
			"process-group signal did not terminate child before deadline: %w",
			ctx.Err(),
		)
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) && exit.Sys().(syscall.WaitStatus).Signal() == signal {
		return nil
	}
	return fmt.Errorf("process group did not exit from %s: %v", signal, err)
}

// reap uses a positive PID only to clean up the probe's single known child.
// It is not a substitute for terminating an agent's arbitrary process tree.
func reap(cmd *exec.Cmd) {
	_ = cmd.Process.Kill()
	_ = cmd.Wait()
}
