cask "flmp" do
  version "0.1.0"
  sha256 :no_check # Verify against FLMP-macos-arm64.dmg.sha256 on GitHub Releases

  url "https://github.com/voklab/flmp/releases/download/v#{version}/FLMP-macos-arm64.dmg"
  name "FLMP (FlowLink MultiPlayer)"
  desc "Real-time peer-to-peer multiplayer collaboration for FL Studio"
  homepage "https://github.com/voklab/flmp"

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "FLMP.app"

  zap trash: [
    "~/.local/share/flmp",
    "~/Documents/Image-Line/FL Studio/Settings/Hardware/FLMP",
    "~/Documents/Image-Line/FL Studio/Settings/Piano roll scripts/(FLMP notes).pyscript",
  ]
end
