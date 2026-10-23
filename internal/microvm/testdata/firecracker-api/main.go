// The fixture exercises inherited executable descriptors without KVM.
package main

import (
	"encoding/json"
	"net"
	"net/http"
	"os"
	"time"
)

func main() {
	if len(os.Args) != 5 || os.Args[1] != "--id" || os.Args[3] != "--api-sock" {
		os.Exit(2)
	}
	listener, err := net.Listen("unix", os.Args[4])
	if err != nil {
		os.Exit(3)
	}
	server := &http.Server{
		ReadHeaderTimeout: time.Second,
		Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/" {
				_ = json.NewEncoder(w).Encode(map[string]string{
					"id": os.Args[2], "state": "Not started",
					"vmm_version": "1.17.0", "app_name": "Firecracker",
				})
				return
			}
			w.WriteHeader(http.StatusNoContent)
		}),
	}
	if server.Serve(listener) != nil {
		os.Exit(4)
	}
}
