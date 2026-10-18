//go:build !linux && !darwin

package server

// readMachine reports nothing on systems without a reader.
func readMachine() machine { return machine{} }
