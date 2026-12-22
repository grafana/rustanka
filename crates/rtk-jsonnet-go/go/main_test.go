package main

import (
	"math"
	"strings"
	"testing"
	"unsafe"
)

// Lengths no real buffer has, which must be refused before anything is read
// or allocated. Each is given with a pointer to a few bytes of Go memory.
var refusedLengths = []uint64{
	maxBuffer + 1,
	math.MaxInt64, // the largest Go int
	1 << 63,       // a negative Go int
	math.MaxUint64,
}

func TestBorrowRefusesLengthsThatDoNotFit(t *testing.T) {
	small := []byte("tiny")
	for _, length := range refusedLengths {
		view, err := borrow(unsafe.Pointer(&small[0]), length)
		if err == nil || view != nil {
			t.Errorf("length %d: got %d bytes and %v", length, len(view), err)
		}
	}
}

// The limit is a Go int, and lengths a C int would have narrowed — 2 GiB goes
// negative, 4 GiB and a little wraps to a few bytes — are within it.
func TestTheLimitIsAGoIntAboveWhatACIntHolds(t *testing.T) {
	if maxBuffer > math.MaxInt {
		t.Fatalf("maxBuffer %d does not fit in an int", maxBuffer)
	}
	if math.MaxInt > math.MaxInt32 && maxBuffer < 1<<32+3 {
		t.Fatalf("maxBuffer %d refuses lengths a 64-bit Go int holds", maxBuffer)
	}
}

func TestBorrowViewsExactlyTheLength(t *testing.T) {
	buffer := []byte("0123456789")
	view, err := borrow(unsafe.Pointer(&buffer[0]), 4)
	if err != nil || string(view) != "0123" {
		t.Fatalf("got %q and %v", view, err)
	}
}

func TestBorrowAcceptsEmptyBuffersAndRefusesNull(t *testing.T) {
	buffer := []byte("x")
	for _, p := range []unsafe.Pointer{nil, unsafe.Pointer(&buffer[0])} {
		view, err := borrow(p, 0)
		if err != nil || len(view) != 0 {
			t.Errorf("%v: got %q and %v", p, view, err)
		}
	}
	if _, err := borrow(nil, 1); err == nil {
		t.Error("one byte at NULL was accepted")
	}
}

// receiving lends receive a small buffer and counts the releases.
func receiving(t *testing.T, ok bool, text string, length uint64) ([]byte, error) {
	t.Helper()
	buffer := []byte(text)
	releases := 0
	got, err := receive(ok, unsafe.Pointer(unsafe.SliceData(buffer)), length, func() { releases++ })
	if releases != 1 {
		t.Fatalf("released %d times", releases)
	}
	return got, err
}

func TestReceiveReleasesAfterCopying(t *testing.T) {
	got, err := receiving(t, true, `{"a":1}`, 7)
	if err != nil || string(got) != `{"a":1}` {
		t.Fatalf("got %q and %v", got, err)
	}
}

func TestReceiveReleasesAnErrorsMessage(t *testing.T) {
	_, err := receiving(t, false, "refused", 7)
	if err == nil || err.Error() != "refused" {
		t.Fatalf("got %v", err)
	}
}

// The failure the C int conversion had: a length that cannot be copied must
// still hand the buffer back, and fail as an ordinary error.
func TestReceiveReleasesWhenTheLengthIsRefused(t *testing.T) {
	for _, length := range refusedLengths {
		_, err := receiving(t, true, "tiny", length)
		if err == nil || !strings.Contains(err.Error(), "more than the") {
			t.Errorf("length %d: got %v", length, err)
		}
	}
}

func TestReceiveReleasesAnEmptyAnswer(t *testing.T) {
	buffer := []byte("x")
	releases := 0
	got, err := receive(true, unsafe.Pointer(&buffer[0]), 0, func() { releases++ })
	if releases != 1 || err != nil || len(got) != 0 {
		t.Fatalf("released %d times, got %q and %v", releases, got, err)
	}
}

func TestReceiveReleasesNothingItWasNotLent(t *testing.T) {
	_, err := receive(true, nil, 0, func() { t.Fatal("released NULL") })
	if err != nil {
		t.Fatal(err)
	}
}
