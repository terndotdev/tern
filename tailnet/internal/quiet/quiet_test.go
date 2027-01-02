package quiet

import (
	"bytes"
	"context"
	"errors"
	"go/ast"
	"go/parser"
	"go/printer"
	"go/token"
	"net"
	"net/netip"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestAListenerIsRefusedBeforeItIsBound(t *testing.T) {
	RefusePorts()
	var config net.ListenConfig
	if err := initListenConfig(&config, netip.MustParseAddr("127.0.0.1"), 0); err != nil {
		t.Fatalf("Tailscale gives up on the calls instead of taking them inside: %v", err)
	}
	l, err := config.Listen(t.Context(), "tcp4", "127.0.0.1:0")
	if err == nil {
		l.Close()
		t.Fatal("it listens")
	}
	if !errors.Is(err, errNoPort) {
		t.Errorf("refused for another reason: %v", err)
	}
}

// Nothing else fails when a new version of Tailscale renames the variable or stops calling it: the
// program builds, and opens a port.
func TestTailscaleStillAsksBeforeItListens(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), time.Minute)
	defer cancel()
	out, err := exec.CommandContext(ctx, "go", "list", "-f", "{{.Dir}}", "tailscale.com/ipn/ipnlocal").Output()
	if err != nil {
		t.Fatalf("go list does not find Tailscale's source: %v", err)
	}
	files := token.NewFileSet()
	path := filepath.Join(strings.TrimSpace(string(out)), "peerapi.go")
	source, err := parser.ParseFile(files, path, nil, 0)
	if err != nil {
		t.Fatal(err)
	}
	var kind string
	asks, listens := token.NoPos, token.NoPos
	for _, declared := range source.Decls {
		switch declared := declared.(type) {
		case *ast.GenDecl:
			for _, spec := range declared.Specs {
				if value, ok := spec.(*ast.ValueSpec); ok && value.Names[0].Name == "initListenConfig" {
					var text bytes.Buffer
					printer.Fprint(&text, files, value.Type)
					kind = text.String()
				}
			}
		case *ast.FuncDecl:
			if declared.Name.Name != "listen" || declared.Recv == nil {
				continue
			}
			ast.Inspect(declared, func(node ast.Node) bool {
				call, ok := node.(*ast.CallExpr)
				if !ok {
					return true
				}
				switch called := call.Fun.(type) {
				case *ast.Ident:
					if called.Name == "initListenConfig" {
						asks = call.Pos()
					}
				case *ast.SelectorExpr:
					if called.Sel.Name == "Listen" && listens == token.NoPos {
						listens = call.Pos()
					}
				}
				return true
			})
		}
	}
	if want := "func(config *net.ListenConfig, addr netip.Addr, tunIfIndex int) error"; kind != want {
		t.Errorf("initListenConfig is %q now, not %q", kind, want)
	}
	if asks == token.NoPos || listens == token.NoPos || asks > listens {
		t.Error("Tailscale no longer calls initListenConfig before it listens")
	}
}
