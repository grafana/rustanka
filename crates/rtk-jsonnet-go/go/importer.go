package main

import (
	"path/filepath"

	jsonnet "github.com/google/go-jsonnet"
)

// Tanka v0.38.0's pkg/jsonnet/implementations/goimpl, reproduced: a virtual
// `tk` library ahead of an ordinary FileImporter. Tanka's extendedImporter
// also has a slot for post-processors, but registers none.

const locationInternal = "<internal>"

// tk.libsonnet.go, verbatim.
var tkLibsonnet = jsonnet.MakeContents(`
{
  env: std.extVar("tanka.dev/environment"),
}
`)

type importer struct {
	files *jsonnet.FileImporter
}

func newImporter(jpath []string) *importer {
	return &importer{files: &jsonnet.FileImporter{JPaths: jpath}}
}

func (i *importer) Import(importedFrom, importedPath string) (jsonnet.Contents, string, error) {
	if importedPath == "tk" {
		return tkLibsonnet, filepath.Join(locationInternal, "tk.libsonnet"), nil
	}
	return i.files.Import(importedFrom, importedPath)
}
