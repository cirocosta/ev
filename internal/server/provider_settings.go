package server

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/providerconfig"
)

// ProviderSettings is the nonsecret machine configuration and editing permissions.
type ProviderSettings struct {
	providerconfig.Snapshot
	CanManage      bool `json:"can_manage"`
	CanSetDefaults bool `json:"can_set_defaults"`
}

// ProviderSettingsRequest replaces the editable machine configuration.
type ProviderSettingsRequest struct {
	Revision string                `json:"revision"`
	Config   providerconfig.Config `json:"config"`
}

// ProviderDefaultsRequest replaces role assignments without changing connections.
type ProviderDefaultsRequest struct {
	Revision string                  `json:"revision"`
	Defaults providerconfig.Defaults `json:"defaults"`
}

// ProviderKeyRequest selects machine-local auth; keys are never returned.
type ProviderKeyRequest struct {
	Revision string `json:"revision"`
	Source   string `json:"source"`
	Key      string `json:"key"`
}

func (h *handler) currentDefaults() (event.Settings, error) {
	if h.config.CurrentDefaults != nil {
		return h.config.CurrentDefaults()
	}
	return h.config.Defaults, nil
}

func (h *handler) currentCatalog() (Models, error) {
	if h.config.CurrentProviders == nil {
		return h.catalog(), nil
	}
	providers, err := h.config.CurrentProviders()
	models := Models{Efforts: Efforts, Providers: providers}
	if len(providers) > 0 {
		models.Models = providers[0].Models
	}
	return models, err
}

func (h *handler) currentAudits() bool {
	if h.config.CurrentAudits != nil {
		return h.config.CurrentAudits()
	}
	return h.config.Audits
}

func providerUnavailable(w http.ResponseWriter) {
	fail(
		w,
		503,
		CodeUnavailable,
		errors.New("provider settings unavailable; check the executing server configuration"),
	)
}

func (h *handler) providerRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /v1/provider-settings", h.providerSettings)
	mux.HandleFunc("PUT /v1/provider-settings", h.saveProviderSettings)
	mux.HandleFunc("PUT /v1/provider-defaults", h.saveProviderDefaults)
	mux.HandleFunc("POST /v1/provider-settings/{id}/key", h.providerKey)
	mux.HandleFunc("DELETE /v1/provider-settings/{id}/key", h.providerKey)
}

func (h *handler) providerAccess(w http.ResponseWriter, manage bool) bool {
	if h.config.ProviderSettings == nil {
		fail(
			w,
			404,
			CodeNotFound,
			errors.New("provider settings unsupported; upgrade the executing server"),
		)
		return false
	}
	if manage && !h.trusted {
		fail(w, 403, CodeForbidden, errors.New("manage providers on the executing machine"))
		return false
	}
	return true
}

func (h *handler) providerSettings(w http.ResponseWriter, _ *http.Request) {
	if !h.providerAccess(w, false) {
		return
	}
	snapshot, err := h.config.ProviderSettings.Read()
	if err != nil {
		providerUnavailable(w)
		return
	}
	reply(w, ProviderSettings{Snapshot: snapshot, CanManage: h.trusted, CanSetDefaults: true})
}

// providerDecode never reflects a submitted credential in an error.
func providerDecode(w http.ResponseWriter, r *http.Request, v any) bool {
	d := json.NewDecoder(http.MaxBytesReader(w, r.Body, maxBody))
	d.DisallowUnknownFields()
	if err := d.Decode(v); err != nil {
		fail(w, 400, CodeInvalid, errors.New("invalid provider settings request"))
		return false
	}
	if err := d.Decode(new(any)); err != io.EOF {
		fail(w, 400, CodeInvalid, errors.New("invalid provider settings request"))
		return false
	}
	return true
}

func providerWriteError(w http.ResponseWriter, err error) {
	if errors.Is(err, providerconfig.ErrConflict) {
		fail(w, 409, CodeConflict, errors.New("provider settings changed; reload before saving"))
		return
	}
	providerUnavailable(w)
}

func (h *handler) saveProviderSettings(w http.ResponseWriter, r *http.Request) {
	if !h.providerAccess(w, true) {
		return
	}
	var request ProviderSettingsRequest
	if !providerDecode(w, r, &request) {
		return
	}
	if err := providerconfig.Validate(request.Config); err != nil {
		fail(w, 400, CodeInvalid, err)
		return
	}
	snapshot, err := h.config.ProviderSettings.Save(request.Revision, request.Config)
	if err != nil {
		providerWriteError(w, err)
		return
	}
	reply(w, ProviderSettings{Snapshot: snapshot, CanManage: h.trusted, CanSetDefaults: true})
}

func (h *handler) saveProviderDefaults(w http.ResponseWriter, r *http.Request) {
	if !h.providerAccess(w, false) {
		return
	}
	var request ProviderDefaultsRequest
	if !providerDecode(w, r, &request) {
		return
	}
	config, err := h.config.ProviderSettings.Config()
	if err != nil {
		providerUnavailable(w)
		return
	}
	config.Defaults = request.Defaults
	if err := providerconfig.Validate(config); err != nil {
		fail(w, 400, CodeInvalid, err)
		return
	}
	snapshot, err := h.config.ProviderSettings.SaveDefaults(request.Revision, request.Defaults)
	if err != nil {
		providerWriteError(w, err)
		return
	}
	reply(w, ProviderSettings{Snapshot: snapshot, CanManage: h.trusted, CanSetDefaults: true})
}

func (h *handler) providerKey(w http.ResponseWriter, r *http.Request) {
	if !h.providerAccess(w, true) {
		return
	}
	request := ProviderKeyRequest{Source: "key"}
	if !providerDecode(w, r, &request) {
		return
	}
	if r.Method == http.MethodDelete {
		request.Source = "logged-out"
	}
	if request.Source == "" {
		request.Source = "key"
	}
	if request.Source != "key" && request.Source != "auto" && request.Source != "logged-out" {
		fail(w, 400, CodeInvalid, errors.New("invalid auth source"))
		return
	}
	if _, err := h.config.ProviderSettings.Config(); err != nil {
		providerUnavailable(w)
		return
	}
	if err := h.config.ProviderSettings.SetAuth(
		request.Revision,
		r.PathValue("id"),
		request.Source,
		request.Key,
	); err != nil {
		if errors.Is(err, providerconfig.ErrConflict) {
			providerWriteError(w, err)
		} else {
			fail(w, 400, CodeInvalid, err)
		}
		return
	}
	h.providerSettings(w, r)
}

func (h *handler) providerSnapshot() (providerconfig.Snapshot, error) {
	if h.config.ProviderSettings == nil {
		return providerconfig.Snapshot{}, nil
	}
	return h.config.ProviderSettings.Read()
}

func (h *handler) selectSettings(
	w http.ResponseWriter,
	provider, model string,
) (event.Settings, bool) {
	defaults, err := h.currentDefaults()
	if err != nil {
		providerUnavailable(w)
		return event.Settings{}, false
	}
	catalog, err := h.currentCatalog()
	if err != nil {
		providerUnavailable(w)
		return event.Settings{}, false
	}
	settings, err := catalog.Select(defaults, provider, model)
	if err != nil {
		fail(w, 400, CodeInvalid, err)
		return event.Settings{}, false
	}
	return settings, true
}
