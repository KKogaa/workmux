#!/usr/bin/env bash
#
# workmux installation script
# Usage: curl -fsSL https://raw.githubusercontent.com/raine/workmux/main/scripts/install.sh | bash
#
# Environment variables:
#   WORKMUX_VERSION      - Pin a specific version (e.g., v0.1.96)
#   WORKMUX_INSTALL_DIR  - Override install directory (default: /usr/local/bin or ~/.local/bin)
#   WORKMUX_SKIP_SKILLS  - Set to skip installing the bundled agent skills
#
# Examples:
#   WORKMUX_VERSION=v0.1.96 bash install.sh
#   WORKMUX_INSTALL_DIR=/opt/bin bash install.sh
#
# ⚠️ IMPORTANT: This script must be EXECUTED, never SOURCED
# ❌ WRONG: source install.sh (will exit your shell on errors)
# ✅ CORRECT: bash install.sh
# ✅ CORRECT: curl -fsSL ... | bash
#

set -e

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

log_info() {
	echo -e "${BLUE}==>${NC} $1"
}

log_success() {
	echo -e "${GREEN}==>${NC} $1"
}

log_warning() {
	echo -e "${YELLOW}==>${NC} $1"
}

log_error() {
	echo -e "${RED}Error:${NC} $1" >&2
}

detect_platform() {
	local os arch

	case "$(uname -s)" in
	Darwin)
		os="darwin"
		;;
	Linux)
		os="linux"
		;;
	*)
		log_error "Unsupported operating system: $(uname -s)"
		echo ""
		echo "workmux supports macOS and Linux."
		echo "For other platforms, try building from source with Cargo:"
		echo "  cargo install workmux"
		echo ""
		exit 1
		;;
	esac

	case "$(uname -m)" in
	x86_64 | amd64)
		arch="amd64"
		;;
	aarch64 | arm64)
		arch="arm64"
		;;
	*)
		log_error "Unsupported architecture: $(uname -m)"
		echo ""
		echo "workmux prebuilt binaries are available for amd64 and arm64."
		echo "For other architectures, try building from source with Cargo:"
		echo "  cargo install workmux"
		echo ""
		exit 1
		;;
	esac

	echo "${os}-${arch}"
}

check_dependencies() {
	local missing=()

	if ! command -v git &>/dev/null; then
		missing+=("git")
	fi

	if ! command -v tmux &>/dev/null; then
		missing+=("tmux")
	fi

	if [ ${#missing[@]} -gt 0 ]; then
		log_warning "Missing required dependencies: ${missing[*]}"
		echo ""
		echo "workmux requires git and tmux to function."
		echo "Please install them first:"
		echo "  - macOS: brew install git tmux"
		echo "  - Ubuntu/Debian: sudo apt install git tmux"
		echo "  - Other Linux: Use your distro's package manager"
		echo ""
		echo "Installation will continue, but workmux won't work until dependencies are installed."
		echo ""
	fi
}

install_from_release() {
	log_info "Installing workmux from GitHub releases..."

	local platform=$1
	local tmp_dir
	tmp_dir=$(mktemp -d)
	trap 'rm -rf "$tmp_dir"' EXIT

	local version="${WORKMUX_VERSION:-}"

	if [ -z "$version" ]; then
		log_info "Fetching latest release..."
		local latest_url="https://api.github.com/repos/raine/workmux/releases/latest"
		local release_json

		if command -v curl &>/dev/null; then
			release_json=$(curl -fsSL --retry 3 --retry-connrefused --connect-timeout 10 --max-time 30 "$latest_url")
		elif command -v wget &>/dev/null; then
			release_json=$(wget --tries=3 --timeout=30 -qO- "$latest_url")
		else
			log_error "Neither curl nor wget found. Please install one of them."
			exit 1
		fi

		version=$(echo "$release_json" | grep '"tag_name"' | sed -E 's/.*"tag_name": "([^"]+)".*/\1/')

		if [ -z "$version" ]; then
			log_error "Failed to fetch latest version"
			echo ""
			echo "This might be due to network issues or GitHub API rate limits."
			echo "You can specify a version manually:"
			echo "  WORKMUX_VERSION=v0.1.96 bash install.sh"
			echo ""
			exit 1
		fi
	fi

	log_info "Installing version: $version"

	local archive_name="workmux-${platform}.tar.gz"
	local download_url="https://github.com/raine/workmux/releases/download/${version}/${archive_name}"

	log_info "Downloading $archive_name..."

	cd "$tmp_dir"
	if command -v curl &>/dev/null; then
		if ! curl -fsSL --retry 3 --retry-connrefused --connect-timeout 10 --max-time 120 -o "$archive_name" "$download_url"; then
			log_error "Download failed"
			echo ""
			echo "The release may not have a prebuilt binary for your platform."
			echo "Try installing with Cargo instead:"
			echo "  cargo install workmux"
			echo ""
			cd - >/dev/null || cd "$HOME"
			exit 1
		fi
	elif command -v wget &>/dev/null; then
		if ! wget --tries=3 --timeout=120 -q -O "$archive_name" "$download_url"; then
			log_error "Download failed"
			echo ""
			echo "The release may not have a prebuilt binary for your platform."
			echo "Try installing with Cargo instead:"
			echo "  cargo install workmux"
			echo ""
			cd - >/dev/null || cd "$HOME"
			exit 1
		fi
	fi

	log_info "Verifying checksum..."
	local checksum_file="${archive_name%.tar.gz}.sha256"
	local checksum_url="https://github.com/raine/workmux/releases/download/${version}/${checksum_file}"

	if command -v curl &>/dev/null; then
		if ! curl -fsSL --retry 3 --retry-connrefused --connect-timeout 10 --max-time 30 -o "$checksum_file" "$checksum_url"; then
			log_error "Failed to download checksum file"
			cd - >/dev/null || cd "$HOME"
			exit 1
		fi
	elif command -v wget &>/dev/null; then
		if ! wget --tries=3 --timeout=30 -q -O "$checksum_file" "$checksum_url"; then
			log_error "Failed to download checksum file"
			cd - >/dev/null || cd "$HOME"
			exit 1
		fi
	fi

	if command -v sha256sum &>/dev/null; then
		if ! sha256sum -c "$checksum_file" &>/dev/null; then
			log_error "Checksum verification failed"
			echo ""
			echo "The downloaded file may be corrupted or tampered with."
			echo "Please try again or report this issue."
			echo ""
			cd - >/dev/null || cd "$HOME"
			exit 1
		fi
	elif command -v shasum &>/dev/null; then
		if ! shasum -a 256 -c "$checksum_file" &>/dev/null; then
			log_error "Checksum verification failed"
			echo ""
			echo "The downloaded file may be corrupted or tampered with."
			echo "Please try again or report this issue."
			echo ""
			cd - >/dev/null || cd "$HOME"
			exit 1
		fi
	else
		log_warning "Neither sha256sum nor shasum found, skipping checksum verification"
	fi

	log_success "Checksum verified"

	log_info "Extracting archive..."
	if ! tar -xzf "$archive_name"; then
		log_error "Failed to extract archive"
		exit 1
	fi

	local install_dir="${WORKMUX_INSTALL_DIR:-}"
	if [ -z "$install_dir" ]; then
		if [[ -w /usr/local/bin ]]; then
			install_dir="/usr/local/bin"
		else
			install_dir="$HOME/.local/bin"
			mkdir -p "$install_dir"
		fi
	fi

	if [ -f "$install_dir/workmux" ]; then
		local existing_version
		existing_version=$("$install_dir/workmux" --version 2>/dev/null | grep -oE 'v[0-9]+\.[0-9]+\.[0-9]+' || echo "unknown")
		log_info "Existing installation found: $existing_version"
		log_info "Upgrading to: $version"
	fi

	log_info "Installing to $install_dir..."
	local tmp_binary="$install_dir/workmux.tmp.$$"

	if [[ -w "$install_dir" ]]; then
		cp workmux "$tmp_binary"
		chmod +x "$tmp_binary"
		mv -f "$tmp_binary" "$install_dir/workmux"
	else
		if ! sudo cp workmux "$tmp_binary"; then
			log_error "Failed to install to $install_dir (sudo required)"
			exit 1
		fi
		sudo chmod +x "$tmp_binary"
		sudo mv -f "$tmp_binary" "$install_dir/workmux"
	fi

	if [[ "$(uname -s)" == "Darwin" ]] && command -v xattr &>/dev/null; then
		xattr -d com.apple.quarantine "$install_dir/workmux" 2>/dev/null || true
	fi

	log_success "workmux installed to $install_dir/workmux"

	if [[ ":$PATH:" != *":$install_dir:"* ]]; then
		log_warning "$install_dir is not in your PATH"
		echo ""
		echo "Add this to your shell profile (~/.bashrc, ~/.zshrc, etc.):"
		echo "  export PATH=\"\$PATH:$install_dir\""
		echo ""
	fi

	cd - >/dev/null || cd "$HOME"

	INSTALL_DIR="$install_dir"
}

verify_installation() {
	local install_dir="$1"

	if [ ! -x "$install_dir/workmux" ]; then
		log_error "workmux binary not found or not executable at $install_dir/workmux"
		exit 1
	fi

	if ! "$install_dir/workmux" --version &>/dev/null; then
		log_error "workmux binary exists but failed to run"
		exit 1
	fi

	log_success "workmux is installed and ready!"
	echo ""
	"$install_dir/workmux" --version
	echo ""

	if ! command -v workmux &>/dev/null; then
		log_warning "$install_dir is not in your PATH"
		echo ""
		echo "Add this to your shell profile (~/.bashrc, ~/.zshrc, etc.):"
		echo "  export PATH=\"\$PATH:$install_dir\""
		echo ""
	fi

	echo "Get started:"
	echo "  cd your-project"
	echo "  workmux init         # (optional) create .workmux.yaml config"
	echo "  workmux add feature  # create a worktree and tmux window"
	echo ""
	echo "Recommended:"
	echo "  alias wm='workmux'   # add to your shell profile for faster typing"
	echo ""
	echo "Documentation: https://workmux.dev"
	echo ""
}

install_skills() {
	local binary="$1"

	if [ -n "${WORKMUX_SKIP_SKILLS:-}" ]; then
		return 0
	fi

	log_info "Installing agent skills..."
	if ! "$binary" setup --skills --yes; then
		log_warning "Agent skills were not installed. Run: $binary setup --skills"
	fi
}

main() {
	echo ""
	echo "🚀 workmux installer"
	echo ""

	log_info "Detecting platform..."
	local platform
	platform=$(detect_platform)
	log_info "Platform: $platform"

	check_dependencies

	install_from_release "$platform"

	verify_installation "$INSTALL_DIR"

	install_skills "$INSTALL_DIR/workmux"
}

main "$@"
