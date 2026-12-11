// Package main is rtk's binding to go-jsonnet, built as a C shared library
// that rtk embeds and opens the first time go-jsonnet is actually used.
//
// The ABI is deliberately small. A request crosses as one JSON document
// (pointer and length); the answer comes back as a status and a buffer the Go
// side allocated with C.malloc, which Rust hands back to rtk_jsonnet_go_free
// once it has copied it. Rust never frees Go's allocations itself, Go never
// holds on to Rust's, and no Go pointer outlives the call it was passed to.
//
// Every request gets a VM of its own, so evaluations on different threads
// share nothing and need no lock.
package main

/*
#include <stdint.h>
#include <stdlib.h>

// Calls one of Rust's native functions. The arguments are a JSON array,
// borrowed for the call. On return *out holds a buffer Rust allocated — the
// JSON result for status 0, a message otherwise — which must be handed back
// to release.
typedef int (*rtk_jsonnet_go_native_call)(
	void *context, uint64_t id,
	const char *arguments, size_t arguments_len,
	char **out, size_t *out_len);

// Releases a buffer the native call handed out.
typedef void (*rtk_jsonnet_go_native_release)(void *context, char *buffer, size_t len);

// Go cannot call a C function pointer itself, so these trampolines do.
static int rtk_jsonnet_go_call_native(
	rtk_jsonnet_go_native_call call, void *context, uint64_t id,
	const char *arguments, size_t arguments_len,
	char **out, size_t *out_len) {
	return call(context, id, arguments, arguments_len, out, out_len);
}

static void rtk_jsonnet_go_release_native(
	rtk_jsonnet_go_native_release release, void *context, char *buffer, size_t len) {
	release(context, buffer, len);
}
*/
import "C"

import (
	"encoding/json"
	"errors"
	"fmt"
	"unsafe"

	jsonnet "github.com/google/go-jsonnet"
	"github.com/google/go-jsonnet/ast"
)

// Statuses returned by rtk_jsonnet_go_evaluate. The buffer holds the
// manifested JSON for statusOK and a message for everything else.
const (
	statusOK = iota
	// go-jsonnet's own diagnostic, stack trace included, exactly as it
	// formatted it.
	statusEvaluation
	// The request could not be read, or Go panicked. Never something the
	// Jsonnet being evaluated did.
	statusInternal
)

// Statuses a native call returns, kept in step with the Rust side.
const (
	nativeOK = iota
	nativeError
)

// binding is one external variable or top-level argument. They are applied in
// the order given: an external variable and external code share one
// namespace in go-jsonnet, as do the two kinds of top-level argument, so a
// later binding of a name replaces an earlier one whatever its kind.
type binding struct {
	Kind  string `json:"kind"`
	Name  string `json:"name"`
	Value string `json:"value"`
}

type snippet struct {
	Filename string `json:"filename"`
	Code     string `json:"code"`
}

// native is one of rtk's native functions. Calling it calls back into Rust
// with its id, which is all Rust needs to find it again.
type native struct {
	Name   string   `json:"name"`
	Params []string `json:"params"`
	ID     uint64   `json:"id"`
}

type request struct {
	// Already in go-jsonnet's order: FileImporter searches the *last* path
	// first, so the Rust side hands rtk's first-wins paths over reversed.
	ImportPaths []string  `json:"importPaths"`
	Bindings    []binding `json:"bindings"`
	Natives     []native  `json:"natives"`
	// Applied only when positive, as Tanka's MakeRawVM does; otherwise
	// go-jsonnet's own default of 500 stands.
	MaxStack int `json:"maxStack"`
	// Exactly one of these is set.
	File    *string  `json:"file"`
	Snippet *snippet `json:"snippet"`
}

// callbacks is how a native function reaches Rust: two function pointers and
// the context they are handed back. Go never dereferences the context.
type callbacks struct {
	call    C.rtk_jsonnet_go_native_call
	release C.rtk_jsonnet_go_native_release
	context unsafe.Pointer
}

// invoke calls native function id with arguments already marshalled to JSON,
// and returns its JSON result or the error it reported.
func (c callbacks) invoke(id uint64, arguments []byte) ([]byte, error) {
	var out *C.char
	var outLen C.size_t
	// The arguments are Go memory holding no Go pointers, borrowed for the
	// call only; Rust copies what it keeps.
	status := C.rtk_jsonnet_go_call_native(
		c.call, c.context, C.uint64_t(id),
		(*C.char)(unsafe.Pointer(unsafe.SliceData(arguments))), C.size_t(len(arguments)),
		&out, &outLen,
	)
	var text []byte
	if out != nil {
		text = C.GoBytes(unsafe.Pointer(out), C.int(outLen))
		C.rtk_jsonnet_go_release_native(c.release, c.context, out, outLen)
	}
	if status != nativeOK {
		return nil, errors.New(string(text))
	}
	return text, nil
}

// function is the go-jsonnet native function standing in for n.
//
// go-jsonnet hands it fully evaluated, manifested arguments — arrays and
// objects included — and turns a returned error into a runtime error whose
// message is the error's own. The result is decoded into the plain values
// go-jsonnet accepts back: nil, bool, float64, string, []interface{} and
// map[string]interface{}.
func (n native) function(c callbacks) *jsonnet.NativeFunction {
	params := make(ast.Identifiers, len(n.Params))
	for i, param := range n.Params {
		params[i] = ast.Identifier(param)
	}
	return &jsonnet.NativeFunction{
		Name:   n.Name,
		Params: params,
		Func: func(arguments []interface{}) (interface{}, error) {
			encoded, err := json.Marshal(arguments)
			if err != nil {
				return nil, fmt.Errorf("passing arguments to %s: %w", n.Name, err)
			}
			text, err := c.invoke(n.ID, encoded)
			if err != nil {
				return nil, err
			}
			var result interface{}
			if err := json.Unmarshal(text, &result); err != nil {
				return nil, fmt.Errorf("reading the result of %s: %w", n.Name, err)
			}
			return result, nil
		},
	}
}

func (r *request) vm(c callbacks) (*jsonnet.VM, error) {
	vm := jsonnet.MakeVM()
	vm.Importer(newImporter(r.ImportPaths))

	for _, b := range r.Bindings {
		switch b.Kind {
		case "extVar":
			vm.ExtVar(b.Name, b.Value)
		case "extCode":
			vm.ExtCode(b.Name, b.Value)
		case "tlaVar":
			vm.TLAVar(b.Name, b.Value)
		case "tlaCode":
			vm.TLACode(b.Name, b.Value)
		default:
			return nil, fmt.Errorf("unknown binding kind %q", b.Kind)
		}
	}

	if len(r.Natives) > 0 && c.call == nil {
		return nil, fmt.Errorf("native functions were requested without a callback")
	}
	for _, n := range r.Natives {
		vm.NativeFunction(n.function(c))
	}

	if r.MaxStack > 0 {
		vm.MaxStack = r.MaxStack
	}

	return vm, nil
}

// evaluate runs the request the way Tanka's goimpl does: EvaluateFile for a
// file, EvaluateAnonymousSnippet for a snippet.
func (r *request) evaluate(c callbacks) (string, error) {
	vm, err := r.vm(c)
	if err != nil {
		return "", internalError{err}
	}

	switch {
	case r.File != nil && r.Snippet == nil:
		return vm.EvaluateFile(*r.File)
	case r.Snippet != nil && r.File == nil:
		return vm.EvaluateAnonymousSnippet(r.Snippet.Filename, r.Snippet.Code)
	default:
		return "", internalError{fmt.Errorf("a request names exactly one of a file and a snippet")}
	}
}

// internalError marks a failure that is rtk's rather than the Jsonnet's.
type internalError struct{ error }

// answer copies text into a C allocation and stores it in *out.
//
// At least one byte is allocated, so that a successful empty answer is never
// mistaken for a failed allocation.
func answer(text string, out **C.char, outLen *C.size_t) {
	size := len(text)
	buffer := C.malloc(C.size_t(max(size, 1)))
	if buffer == nil {
		panic("rtk-jsonnet-go: out of memory")
	}
	copy(unsafe.Slice((*byte)(buffer), size), text)
	*out = (*C.char)(buffer)
	*outLen = C.size_t(size)
}

// rtk_jsonnet_go_evaluate evaluates one request.
//
// call and release are how the request's native functions reach Rust, and
// callbackContext is handed back to them untouched: Go never dereferences it.
// Both may be NULL for a request with no native functions. Nothing is
// retained after the call returns.
//
// *out is always set to a buffer that must be released with
// rtk_jsonnet_go_free, whatever the status.
//
//export rtk_jsonnet_go_evaluate
func rtk_jsonnet_go_evaluate(
	requestPtr *C.char,
	requestLen C.size_t,
	call C.rtk_jsonnet_go_native_call,
	release C.rtk_jsonnet_go_native_release,
	callbackContext unsafe.Pointer,
	out **C.char,
	outLen *C.size_t,
) (status C.int) {
	// A panic must not unwind into Rust, where it would take the process
	// down. Go's fatal errors (running out of memory, a goroutine stack
	// exhausted) cannot be recovered from and still will.
	defer func() {
		if recovered := recover(); recovered != nil {
			status = statusInternal
			answer(fmt.Sprintf("go-jsonnet panicked: %v", recovered), out, outLen)
		}
	}()

	// Borrowed for the length of the call only: Unmarshal copies what it keeps.
	input := unsafe.Slice((*byte)(unsafe.Pointer(requestPtr)), int(requestLen))

	var r request
	if err := json.Unmarshal(input, &r); err != nil {
		answer(fmt.Sprintf("reading the request: %v", err), out, outLen)
		return statusInternal
	}

	output, err := r.evaluate(callbacks{call: call, release: release, context: callbackContext})
	switch err.(type) {
	case nil:
		answer(output, out, outLen)
		return statusOK
	case internalError:
		answer(err.Error(), out, outLen)
		return statusInternal
	default:
		answer(err.Error(), out, outLen)
		return statusEvaluation
	}
}

// rtk_jsonnet_go_version reports the go-jsonnet this library was built with.
// The buffer must be released with rtk_jsonnet_go_free.
//
//export rtk_jsonnet_go_version
func rtk_jsonnet_go_version(out **C.char, outLen *C.size_t) {
	answer(jsonnet.Version(), out, outLen)
}

// rtk_jsonnet_go_free releases a buffer this library handed out.
//
//export rtk_jsonnet_go_free
func rtk_jsonnet_go_free(buffer *C.char) {
	C.free(unsafe.Pointer(buffer))
}

// A shared library built from package main still needs a main.
func main() {}
