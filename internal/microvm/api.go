package microvm

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"time"
)

type apiClient struct{ client *http.Client }

func newAPI(socket string) *apiClient {
	dialer := &net.Dialer{}
	return &apiClient{client: &http.Client{
		Timeout: 2 * time.Second,
		Transport: &http.Transport{
			DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
				return dialer.DialContext(ctx, "unix", socket)
			},
		},
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}}
}

const maxAPIResponse = 64 << 10

func (a *apiClient) request(ctx context.Context, method, path string, in any, out any) error {
	var body []byte
	if in != nil {
		var err error
		body, err = json.Marshal(in)
		if err != nil {
			return err
		}
	}
	req, err := http.NewRequestWithContext(
		ctx,
		method,
		"http://firecracker"+path,
		bytes.NewReader(body),
	)
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	response, err := a.client.Do(req)
	if err != nil {
		return err
	}
	defer func() { _ = response.Body.Close() }()
	return readAPIResponse(response, out)
}

func readAPIResponse(response *http.Response, out any) error {
	data, err := io.ReadAll(io.LimitReader(response.Body, maxAPIResponse+1))
	if err != nil {
		return err
	}
	if len(data) > maxAPIResponse {
		return errors.New("the Firecracker API response exceeds 64 KiB")
	}
	want := http.StatusNoContent
	if out != nil {
		want = http.StatusOK
	}
	if response.StatusCode != want {
		return fmt.Errorf(
			"the Firecracker %s %s request returned HTTP %d; inspect its log",
			response.Request.Method,
			response.Request.URL.Path,
			response.StatusCode,
		)
	}
	if out != nil {
		return json.Unmarshal(data, out)
	}
	return nil
}

type instanceInfo struct {
	ID      string `json:"id"`
	State   string `json:"state"`
	Version string `json:"vmm_version"`
	App     string `json:"app_name"`
}

func (i instanceInfo) check(id string) error {
	if i.ID != id || i.State != "Not started" || i.Version != Version || i.App != "Firecracker" {
		return fmt.Errorf(
			"unexpected Firecracker identity or state; require version %s and a fresh incarnation",
			Version,
		)
	}
	return nil
}

func (a *apiClient) info(ctx context.Context) (instanceInfo, error) {
	var info instanceInfo
	err := a.request(ctx, http.MethodGet, "/", nil, &info)
	return info, err
}

func (a *apiClient) configure(ctx context.Context, c Config, vsock string) error {
	// file descriptors 3-5 come from ExtraFiles. Opening through proc pins
	// the exact locked backing even if an operator renames its host path.
	steps := []struct {
		path string
		body any
	}{
		{"/machine-config", machineConfig{c.CPUs, c.MemoryMiB}},
		{
			"/boot-source",
			bootSource{
				"/proc/self/fd/5",
				"console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init",
			},
		},
		{"/drives/rootfs", drive{"rootfs", "/proc/self/fd/3", true, false}},
		{"/drives/data", drive{"data", "/proc/self/fd/4", false, false}},
		{"/vsock", vsockConfig{3, vsock}},
		{"/actions", action{"InstanceStart"}},
	}
	for _, step := range steps {
		if err := a.request(ctx, http.MethodPut, step.path, step.body, nil); err != nil {
			return fmt.Errorf("configure microVM %s: %w", step.path, err)
		}
	}
	return nil
}

type machineConfig struct {
	CPUs      int `json:"vcpu_count"`
	MemoryMiB int `json:"mem_size_mib"`
}

type bootSource struct {
	Kernel string `json:"kernel_image_path"`
	Args   string `json:"boot_args"`
}

type drive struct {
	ID       string `json:"drive_id"`
	Path     string `json:"path_on_host"`
	Root     bool   `json:"is_root_device"`
	ReadOnly bool   `json:"is_read_only"`
}

type vsockConfig struct {
	CID  int    `json:"guest_cid"`
	Path string `json:"uds_path"`
}

type action struct {
	Type string `json:"action_type"`
}
