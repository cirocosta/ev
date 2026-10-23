package cluster

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"unicode"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/microvm"
)

const maxImageRecipeBytes = 4096

// imageRecipe identifies immutable prepared inputs, never machine lifecycle or
// asset availability. Its canonical bytes are named by MachineCreate.Image.
// Root includes the exact installed guest executable and system services.
type imageRecipe struct {
	Schema     uint32       `json:"schema"`
	Platform   string       `json:"platform"`
	BootAPI    uint32       `json:"boot_api"`
	VMMVersion string       `json:"vmm_version"`
	VMM        imageContent `json:"vmm"`
	Kernel     imageContent `json:"kernel"`
	Root       imageContent `json:"root"`
	GuestBuild string       `json:"guest_build"`
	GuestAPI   uint32       `json:"guest_api"`
}

// imageContent names bytes under the private asset root by their digest.
// Consumers must verify and retain open handles; a path is not verification.
type imageContent struct {
	SHA256 string `json:"sha256"`
	Bytes  int64  `json:"bytes"`
}

func (r imageRecipe) check() error {
	if r.Schema != 1 || r.Platform != "linux/amd64" || r.BootAPI != 1 ||
		r.VMMVersion != microvm.Version {
		return errors.New("unsupported worker image recipe; prepare a compatible image")
	}
	for _, content := range []imageContent{r.VMM, r.Kernel, r.Root} {
		if !imageDigest(content.SHA256) || content.Bytes <= 0 || content.Bytes > 64<<30 {
			return errors.New("worker image requires bounded content sizes and SHA-256 identities")
		}
	}
	if len(r.GuestBuild) == 0 || len(r.GuestBuild) > 128 || !utf8.ValidString(r.GuestBuild) ||
		strings.IndexFunc(r.GuestBuild, unicode.IsControl) >= 0 || r.GuestAPI == 0 {
		return errors.New("worker image requires the exact guest build and API")
	}
	return nil
}

func imageDigest(value string) bool {
	decoded, err := hex.DecodeString(value)
	return err == nil && len(decoded) == sha256.Size && hex.EncodeToString(decoded) == value
}

func encodeImageRecipe(r imageRecipe) ([]byte, error) {
	if err := r.check(); err != nil {
		return nil, err
	}
	data, err := json.Marshal(r)
	if err != nil {
		return nil, err
	}
	return append(data, '\n'), nil
}

// writeImageRecipe publishes without replacing another writer's content. dir
// must already be private and caller-controlled. Errors never authorize effects.
func writeImageRecipe(dir string, recipe imageRecipe) (string, error) {
	data, err := encodeImageRecipe(recipe)
	if err != nil {
		return "", err
	}
	id := fmt.Sprintf("%x", sha256.Sum256(data))
	file, err := os.CreateTemp(dir, ".image-*")
	if err != nil {
		return "", err
	}
	defer func() { _ = os.Remove(file.Name()) }()
	_, writeErr := file.Write(data)
	if err := errors.Join(writeErr, file.Sync(), file.Close()); err != nil {
		return "", err
	}
	if err := os.Link(
		file.Name(),
		filepath.Join(dir, id),
	); err != nil &&
		!errors.Is(err, os.ErrExist) {
		return "", err
	}
	if err := os.Remove(file.Name()); err != nil {
		return "", err
	}
	// validate and sync the published inode, including an existing winner.
	if _, err := loadImageRecipe(dir, id, true); err != nil {
		return "", err
	}
	return id, nil
}

// readImageRecipe has no publication, repair, download or launch effects.
func readImageRecipe(dir, id string) (imageRecipe, error) {
	return loadImageRecipe(dir, id, false)
}

func loadImageRecipe(dir, id string, durable bool) (imageRecipe, error) {
	if !imageDigest(id) {
		return imageRecipe{}, errors.New("worker image identity must be a SHA-256 digest")
	}
	file, err := os.OpenFile(
		filepath.Join(dir, id),
		os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK,
		0,
	)
	if err != nil {
		return imageRecipe{}, err
	}
	defer func() { _ = file.Close() }()
	data, err := readImageRecipeFile(file)
	if err != nil {
		return imageRecipe{}, err
	}
	recipe, err := decodeImageRecipe(data, id)
	if err != nil {
		return imageRecipe{}, err
	}
	if durable {
		if err := errors.Join(file.Sync(), syncMachineDirectory(dir)); err != nil {
			return imageRecipe{}, err
		}
	}
	return recipe, nil
}

func readImageRecipeFile(file *os.File) ([]byte, error) {
	info, err := file.Stat()
	if err != nil {
		return nil, err
	}
	stat, ok := info.Sys().(*syscall.Stat_t)
	if !ok || !info.Mode().IsRegular() || info.Size() <= 0 || info.Size() > maxImageRecipeBytes ||
		info.Mode().Perm()&0o077 != 0 || stat.Uid != uint32(os.Geteuid()) {
		return nil, errors.New(
			"worker image recipe must be a bounded private regular file owned by this user",
		)
	}
	data, err := io.ReadAll(io.LimitReader(file, maxImageRecipeBytes+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) != info.Size() {
		return nil, errors.New(
			"worker image recipe changed while reading; restore the verified image",
		)
	}
	return data, nil
}

func decodeImageRecipe(data []byte, id string) (imageRecipe, error) {
	if fmt.Sprintf("%x", sha256.Sum256(data)) != id {
		return imageRecipe{}, errors.New(
			"worker image recipe digest mismatch; restore the verified image",
		)
	}
	var recipe imageRecipe
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&recipe); err != nil {
		return imageRecipe{}, err
	}
	canonical, err := encodeImageRecipe(recipe)
	if err != nil {
		return imageRecipe{}, err
	}
	if !bytes.Equal(data, canonical) {
		return imageRecipe{}, errors.New("worker image recipe must use its canonical encoding")
	}
	return recipe, nil
}
