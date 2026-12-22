// Package main is rtk's binding to go-jsonnet. On Linux it is built as a C
// archive that rtk links statically, and whose runtime rtk starts the first
// time go-jsonnet is actually used; elsewhere it is built as a C shared
// library that rtk embeds and opens at that moment. The source is the same
// for both.
//
// The ABI is deliberately small. A request crosses as one JSON document
// (pointer and length); the answer comes back as a status and a buffer the Go
// side allocated with C.malloc, which Rust hands back to rtk_jsonnet_go_free
// once it has copied it. Rust never frees Go's allocations itself, Go never
// holds on to Rust's, and no Go pointer outlives the call it was passed to.
//
// Lengths cross as size_t and become a Go int only through borrow, which
// refuses one that does not fit rather than letting it wrap. A buffer the
// other side lent is released by a defer scheduled as soon as it is received,
// so that no path out — an error, a panic — skips it.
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
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"math"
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

// maxBuffer is the most either side accepts from the other: as much as a Go
// int can count, and at most 1 TiB. That is far beyond anything an evaluation
// can hold, and well inside what unsafe.Slice accepts on a 64-bit platform,
// so a length past it is an ordinary error rather than a panic.
const maxBuffer uint64 = min(1<<40, math.MaxInt)

// borrow views length bytes at p, which the other side owns, as a slice.
//
// The length is checked before anything is read or allocated, so a nonsense
// one costs nothing. A zero length is an empty slice whatever p is.
func borrow(p unsafe.Pointer, length uint64) ([]byte, error) {
	switch {
	case length == 0:
		return nil, nil
	case length > maxBuffer:
		return nil, fmt.Errorf("a buffer of %d bytes is more than the %d accepted", length, maxBuffer)
	case p == nil:
		return nil, fmt.Errorf("a buffer of %d bytes at NULL", length)
	}
	return unsafe.Slice((*byte)(p), int(length)), nil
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
	return receive(status == nativeOK, unsafe.Pointer(out), uint64(outLen), func() {
		C.rtk_jsonnet_go_release_native(c.release, c.context, out, outLen)
	})
}

// receive copies the answer a native call lent, at p, and hands it back with
// release exactly once, whatever happens to the copy. ok says whether it is
// the function's JSON result or the message of its error.
//
// Free of cgo, so that its tests can lend it Go memory.
func receive(ok bool, p unsafe.Pointer, length uint64, release func()) ([]byte, error) {
	if p != nil {
		defer release()
	}
	view, err := borrow(p, length)
	if err != nil {
		return nil, fmt.Errorf("reading a native function's answer: %w", err)
	}
	text := bytes.Clone(view)
	if !ok {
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

	if len(r.Natives) > 0 && (c.call == nil || c.release == nil) {
		return nil, fmt.Errorf("native functions were requested without both callbacks")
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
// It cannot panic, so the recovery in rtk_jsonnet_go_evaluate can always use
// it: cgo's C.malloc never returns NULL (running out of memory is fatal, as
// it is for Go's own allocations). At least one byte is allocated, so that
// even an empty answer is a buffer that rtk_jsonnet_go_free accepts.
func answer(text string, out **C.char, outLen *C.size_t) {
	size := len(text)
	buffer := C.malloc(C.size_t(max(size, 1)))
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
	input, err := borrow(unsafe.Pointer(requestPtr), uint64(requestLen))
	if err != nil {
		answer(fmt.Sprintf("reading the request: %v", err), out, outLen)
		return statusInternal
	}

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

// A C archive or shared library built from package main still needs a main.
func main() {}
