package kube

import (
	"encoding/json"
	"strconv"
)

func (c *Cluster) manifests(child string) map[string]object {
	n := name(child)
	metadata := object{
		"name":      n,
		"namespace": c.config.Namespace,
		"labels":    object{ownerLabel: c.owner, childLabel: child},
	}
	pvc := object{
		"apiVersion": "v1",
		"kind":       "PersistentVolumeClaim",
		"metadata":   metadata,
		"spec": object{
			"accessModes": []any{"ReadWriteOnce"},
			"resources":   object{"requests": object{"storage": "1Gi"}},
		},
	}
	secret := object{
		"apiVersion": "v1",
		"kind":       "Secret",
		"metadata":   metadata,
		"type":       "Opaque",
		"data":       object{"token": secretData(c.token(child))},
	}
	pod := object{"apiVersion": "v1", "kind": "Pod", "metadata": metadata, "spec": object{
		"automountServiceAccountToken": false,
		"restartPolicy":                "Never",
		"securityContext": object{
			"runAsNonRoot":   true,
			"runAsUser":      1000,
			"runAsGroup":     1000,
			"fsGroup":        1000,
			"seccompProfile": object{"type": "RuntimeDefault"},
		},
		"containers": []any{
			object{
				"name":            "worker",
				"image":           c.config.Image,
				"imagePullPolicy": "IfNotPresent",
				"workingDir":      "/data",
				"command": []any{
					"ev",
					"pod-worker",
					"--session",
					child,
					"--listen",
					"0.0.0.0:8080",
					"--token-file",
					"/run/ev/token",
					"--model",
					c.config.Model,
					"--effort",
					c.config.Effort,
					"--window",
					strconv.Itoa(c.config.Window),
				},
				"env": []any{
					object{"name": "HOME", "value": "/data/home"},
					object{"name": "EV_STATE", "value": "/data/state"},
					object{"name": "EV_HOME", "value": "/data/config"},
					object{"name": "CODEX_HOME", "value": "/data/no-codex"},
				},
				"securityContext": object{
					"allowPrivilegeEscalation": false,
					"capabilities":             object{"drop": []any{"ALL"}},
				},
				"resources": object{
					"requests": object{"cpu": "100m", "memory": "64Mi"},
					"limits":   object{"cpu": "1", "memory": "512Mi"},
				},
				"volumeMounts": []any{
					object{"name": "data", "mountPath": "/data"},
					object{"name": "token", "mountPath": "/run/ev", "readOnly": true},
				},
			},
		},
		"volumes": []any{
			object{"name": "data", "persistentVolumeClaim": object{"claimName": n}},
			object{"name": "token", "secret": object{"secretName": n, "defaultMode": 288}},
		},
	}}
	// normalize numbers and map types exactly as kubectl's JSON decoder does.
	result := map[string]object{"pvc": pvc, "secret": secret, "pod": pod}
	b, _ := json.Marshal(result)
	_ = json.Unmarshal(b, &result)
	return result
}
