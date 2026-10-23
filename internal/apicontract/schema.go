// Package apicontract describes the existing HTTP API for build-time tools.
package apicontract

import (
	"encoding"
	"encoding/json"
	"fmt"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

type schema map[string]any

type schemaKey struct {
	typeOf reflect.Type
	input  bool
}

type schemas struct {
	definitions map[string]schema
	seen        map[schemaKey]string
}

func newSchemas() *schemas {
	return &schemas{definitions: map[string]schema{}, seen: map[schemaKey]string{}}
}

var (
	timeType = reflect.TypeFor[time.Time]()
	rawType  = reflect.TypeFor[json.RawMessage]()
	jsonType = reflect.TypeFor[json.Marshaler]()
	textType = reflect.TypeFor[encoding.TextMarshaler]()
)

func (s *schemas) of(t reflect.Type, input bool) (schema, error) {
	if special := specialSchema(t); special != nil {
		if input && t != rawType {
			special = nullable(special)
		}
		return special, nil
	}
	if t.Kind() == reflect.Pointer {
		inner, err := s.of(t.Elem(), input)
		return nullable(inner), err
	}
	if customMarshaler(t) {
		return nil, fmt.Errorf("describe custom JSON encoding for %s explicitly", t)
	}
	if t.Kind() == reflect.Struct {
		return s.structure(t, input)
	}
	value, err := s.value(t, input)
	if input && t.Kind() != reflect.Slice && t.Kind() != reflect.Map {
		value = nullable(value)
	}
	return value, err
}

func customMarshaler(t reflect.Type) bool {
	for _, encoding := range []reflect.Type{jsonType, textType} {
		if t.Implements(encoding) || reflect.PointerTo(t).Implements(encoding) {
			return true
		}
	}
	return false
}

func specialSchema(t reflect.Type) schema {
	switch t {
	case timeType:
		return schema{"type": "string", "format": "date-time"}
	case rawType:
		return schema{"description": "Opaque JSON preserved without interpretation."}
	}
	return nil
}

func (s *schemas) value(t reflect.Type, input bool) (schema, error) {
	switch t.Kind() {
	case reflect.String:
		return schema{"type": "string"}, nil
	case reflect.Bool:
		return schema{"type": "boolean"}, nil
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64:
		return signedSchema(t), nil
	case reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64:
		return unsignedSchema(t), nil
	case reflect.Float32, reflect.Float64:
		return schema{"type": "number"}, nil
	case reflect.Slice, reflect.Array:
		return s.array(t, input)
	case reflect.Map:
		return s.mapping(t, input)
	default:
		return nil, fmt.Errorf("describe unsupported wire type %s explicitly", t)
	}
}

func signedSchema(t reflect.Type) schema {
	maximum := int64(^uint64(0) >> (65 - t.Bits()))
	out := schema{
		"type":    "integer",
		"minimum": json.Number(strconv.FormatInt(-maximum-1, 10)),
		"maximum": json.Number(strconv.FormatInt(maximum, 10)),
	}
	if t == reflect.TypeFor[time.Duration]() {
		out["description"] = "Duration in integer nanoseconds."
	}
	return out
}

func unsignedSchema(t reflect.Type) schema {
	maximum := ^uint64(0) >> (64 - t.Bits())
	out := schema{
		"type":    "integer",
		"minimum": 0,
		"maximum": json.Number(strconv.FormatUint(maximum, 10)),
	}
	if t.Kind() == reflect.Uint64 || t.Kind() == reflect.Uint {
		out["description"] = "Unsigned integer; use lossless JSON number handling above 9007199254740991."
	}
	return out
}

func (s *schemas) array(t reflect.Type, input bool) (schema, error) {
	if t.Elem().Kind() == reflect.Uint8 {
		return nullable(schema{"type": "string", "contentEncoding": "base64"}), nil
	}
	items, err := s.of(t.Elem(), input)
	out := schema{"type": "array", "items": items}
	if t.Kind() == reflect.Slice {
		out = nullable(out)
	}
	return out, err
}

func (s *schemas) mapping(t reflect.Type, input bool) (schema, error) {
	if t.Key().Kind() != reflect.String {
		return nil, fmt.Errorf("describe non-string map key in %s explicitly", t)
	}
	value, err := s.of(t.Elem(), input)
	return nullable(schema{"type": "object", "additionalProperties": value}), err
}

func nullable(value schema) schema {
	if value == nil {
		return nil
	}
	return schema{"anyOf": []schema{value, {"type": "null"}}}
}

func (s *schemas) structure(t reflect.Type, input bool) (schema, error) {
	if t.Name() == "" {
		return s.fields(t, input)
	}
	key := schemaKey{typeOf: t, input: input}
	if name, ok := s.seen[key]; ok {
		return reference(name), nil
	}
	name := schemaName(t, input)
	s.seen[key] = name
	fields, err := s.fields(t, input)
	if err != nil {
		return nil, err
	}
	if t == reflect.TypeFor[event.Event]() && !input {
		eventVariants(fields)
	}
	s.definitions[name] = fields
	return reference(name), nil
}

func schemaName(t reflect.Type, input bool) string {
	path := strings.Split(t.PkgPath(), "/")
	name := path[len(path)-1] + "." + t.Name()
	if input {
		name += ".Request"
	}
	return name
}

func reference(name string) schema {
	return schema{"$ref": "#/components/schemas/" + name}
}

func (s *schemas) fields(t reflect.Type, input bool) (schema, error) {
	properties := map[string]any{}
	required := []string{}
	if err := s.addFields(t, input, properties, &required); err != nil {
		return nil, err
	}
	out := schema{"type": "object", "properties": properties}
	if input {
		out["type"] = []string{"object", "null"}
		out["additionalProperties"] = false
	}
	if len(required) > 0 {
		slices.Sort(required)
		out["required"] = required
	}
	return out, nil
}

func (s *schemas) addFields(
	t reflect.Type,
	input bool,
	properties map[string]any,
	required *[]string,
) error {
	for i := range t.NumField() {
		field := t.Field(i)
		if field.PkgPath != "" || field.Tag.Get("json") == "-" {
			continue
		}
		if err := s.addField(field, input, properties, required); err != nil {
			return err
		}
	}
	return nil
}

func (s *schemas) addField(
	field reflect.StructField,
	input bool,
	properties map[string]any,
	required *[]string,
) error {
	name, options, _ := strings.Cut(field.Tag.Get("json"), ",")
	if field.Anonymous && name == "" {
		return s.addEmbedded(field.Type, input, properties, required)
	}
	if name == "" {
		name = field.Name
	}
	value, err := s.of(field.Type, input)
	if err != nil {
		return fmt.Errorf("%s: %w", name, err)
	}
	if !input && options != "" {
		value = omitNull(value, field.Type)
	}
	properties[name] = value
	if !input && !strings.Contains(options, "omitempty") && !strings.Contains(options, "omitzero") {
		*required = append(*required, name)
	}
	return nil
}

func (s *schemas) addEmbedded(
	t reflect.Type,
	input bool,
	properties map[string]any,
	required *[]string,
) error {
	if t.Kind() == reflect.Pointer {
		t = t.Elem()
	}
	if t.Kind() != reflect.Struct {
		return fmt.Errorf("describe embedded non-struct %s explicitly", t)
	}
	return s.addFields(t, input, properties, required)
}

func omitNull(value schema, t reflect.Type) schema {
	switch t.Kind() {
	case reflect.Pointer, reflect.Slice, reflect.Map:
		if choices, ok := value["anyOf"].([]schema); ok && len(choices) == 2 {
			return choices[0]
		}
	}
	return value
}
