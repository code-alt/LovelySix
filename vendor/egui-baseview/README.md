# egui-baseview, with one addition

A copy of [egui-baseview](https://github.com/BillyDM/egui-baseview) 0.5.0 at commit
`ec70c3fe6b2f070dcacbc22924431edbe24bd1c0`, by Billy Messenger, under the MIT licence in `LICENSE`.

Changes for LovelySix:

- `Queue::design_size`: content laid out for one fixed size is scaled to fill the window, whatever size
  the window has. The original only knows the display's own scale.
- The wgpu renderer, the examples and a few unused dependencies are left out.
