"""
Esporta il modello di colorizzazione di Zhang et al. (ECCV 2016) in formato ONNX.

Gira automaticamente su GitHub Actions (job "model"), ma si puo' lanciare anche in locale:
    py -m pip install torch --index-url https://download.pytorch.org/whl/cpu
    py -m pip install onnx onnxruntime scikit-image ipython pillow
    git clone --depth 1 https://github.com/richzhang/colorization
    py tools/export_colorization_onnx.py colorization models/colorization_eccv16.onnx

Ingresso:  L  float32 [1, 1, 256, 256]  luminosita' L* (0-100)
Uscita:    ab float32 [1, 2, 64, 64]    canali a*, b* (prima dell'ingrandimento x4, fatto dall'app)
I pesi sono gli stessi del file colorization_release_v2.caffemodel usato da test_colorizzazione.py.
"""
import sys
from pathlib import Path

import numpy as np
import torch

repo, out = Path(sys.argv[1]), Path(sys.argv[2])
sys.path.insert(0, str(repo))
from colorizers import eccv16  # noqa: E402

m = eccv16(pretrained=True).eval()


class Wrapper(torch.nn.Module):
    def __init__(self, m):
        super().__init__()
        self.m = m

    def forward(self, l):
        m = self.m
        x = m.normalize_l(l)
        for blk in (m.model1, m.model2, m.model3, m.model4, m.model5, m.model6, m.model7, m.model8):
            x = blk(x)
        return m.unnormalize_ab(m.model_out(m.softmax(x)))


w = Wrapper(m).eval()
dummy = torch.full((1, 1, 256, 256), 50.0)
out.parent.mkdir(parents=True, exist_ok=True)
kwargs = dict(input_names=["L"], output_names=["ab"], opset_version=17, do_constant_folding=True)
try:
    torch.onnx.export(w, dummy, str(out), dynamo=False, **kwargs)
except TypeError:  # versioni di torch senza il parametro dynamo
    torch.onnx.export(w, dummy, str(out), **kwargs)

# Verifica: onnxruntime deve dare lo stesso risultato di PyTorch
import onnx  # noqa: E402
import onnxruntime as ort  # noqa: E402

onnx.checker.check_model(str(out))
grad = torch.linspace(0, 100, 256).repeat(256, 1).reshape(1, 1, 256, 256)
with torch.no_grad():
    ref = w(grad).numpy()
sess = ort.InferenceSession(str(out), providers=["CPUExecutionProvider"])
got = sess.run(None, {"L": grad.numpy()})[0]
err = float(np.abs(ref - got).max())
print(f"uscita {got.shape}, intervallo ab [{got.min():.1f}, {got.max():.1f}], differenza max {err:.5f}")
assert got.shape == (1, 2, 64, 64), got.shape
assert err < 1e-2, err
print(f"OK: {out} ({out.stat().st_size / 1e6:.1f} MB)")
