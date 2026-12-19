#!/usr/bin/env bash
# Optional download of the OmniParser icon detector used by `ui --tier2`.
#
# The model is NOT bundled with Octodroid. It is licensed separately and is
# not covered by Octodroid's Apache-2.0 licence.
#
# Model: Microsoft OmniParser `icon_detect` (YOLOv8 based)
# Source: https://huggingface.co/microsoft/OmniParser-v2.0/tree/main/icon_detect
# Licence: AGPL-3.0 (the Ultralytics YOLOv8 training code and the fine-tuned
#          weights are AGPL-3.0). See the LICENSE file next to the weights.
#
# By running this script you explicitly opt in to downloading an AGPL-3.0
# model. If you redistribute an app that bundles it, AGPL-3.0 obligations
# apply to that combination. OmniParser also publishes an MIT-licensed
# detector (`icon_detect_v3`), but it is a different architecture and is not
# compatible with the decoder in Tier2VisionEngine.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ASSETS="$ROOT/mobile/app/src/main/assets"
MODEL_URL="https://huggingface.co/microsoft/OmniParser-v2.0/resolve/main/icon_detect/model.pt"

mkdir -p "$ASSETS"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

echo "This will download an AGPL-3.0 model from Microsoft's official OmniParser repo."
echo "Source: $MODEL_URL"
echo

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required to convert the PyTorch checkpoint to ONNX." >&2
  exit 1
fi

python3 -c 'import ultralytics' >/dev/null 2>&1 || {
  echo "The 'ultralytics' Python package is required (AGPL-3.0)." >&2
  echo "Install it with: python3 -m pip install 'ultralytics>=8.3'" >&2
  exit 1
}

echo "Downloading model.pt ..."
curl -fL --retry 3 -o "$WORK/model.pt" "$MODEL_URL"

echo "Exporting to ONNX (640x640, FP32) ..."
python3 - "$WORK/model.pt" "$WORK" <<'PY'
import sys
from ultralytics import YOLO
model_path, out_dir = sys.argv[1], sys.argv[2]
model = YOLO(model_path)
exported = model.export(format="onnx", imgsz=640, opset=12, simplify=False, dynamic=False)
print(exported)
PY

ONNX="$(find "$WORK" -maxdepth 1 -name '*.onnx' -print -quit)"
if [[ -z "$ONNX" ]]; then
  echo "ONNX export did not produce a file." >&2
  exit 1
fi

cp "$ONNX" "$ASSETS/icon_detect.onnx"
echo
echo "Installed: $ASSETS/icon_detect.onnx"
echo "Licence: AGPL-3.0. Keep the model out of version control."
