cask "flmp" do
  version "0.3.2"
  sha256 :no_check # Prefer the SHA-256-pinned flmp.rb attached to each GitHub Release

  url "https://github.com/voklab/flmp/releases/download/v#{version}/FLMP-v#{version}-macos-arm64.dmg"
  name "FLMP (FlowLink MultiPlayer)"
  desc "Real-time peer-to-peer multiplayer collaboration for FL Studio"
  homepage "https://flmp.app"

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "FLMP.app"

  zap trash: [
    "~/.local/share/flmp",
    "~/Documents/Image-Line/FL Studio/Settings/Hardware/FLMP",
    "~/Documents/Image-Line/FL Studio/Settings/Piano roll scripts/(FLMP notes).pyscript",
  ]
end
