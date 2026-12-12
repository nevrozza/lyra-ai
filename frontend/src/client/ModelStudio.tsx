import { useEffect, useRef, useState } from 'react';
import * as T from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { GLTFLoader, type GLTF } from 'three/addons/loaders/GLTFLoader.js';
import { readModel } from './api';
import { checkModel } from './modelFormat';
import type { ModelSource } from './ModelPreview';

const views: Record<string, number[]> = {
  Спереди: [0, 0, 1],
  Сзади: [0, 0, -1],
  Слева: [-1, 0, 0],
  Справа: [1, 0, 0],
  Сверху: [0, 1, 0.0001],
};
const modes = ['Материал', 'Без света', 'Геометрия', 'Сетка', 'Нормали', 'Скелет'];
const number = new Intl.NumberFormat('ru');
function prepare(data: GLTF) {
  const scene = new T.Scene(),
    wrap = new T.Group(),
    model = data.scene;
  scene.add(wrap);
  wrap.add(model);
  const key = new T.DirectionalLight(0xfff3e5, 2.4);
  key.position.set(3, 5, 4);
  const rim = new T.DirectionalLight(0xaccaff, 1.8);
  rim.position.set(-4, 2, -3);
  scene.add(new T.HemisphereLight(0xffffff, 0x9394ae, 1.65), key, rim);
  const box = new T.Box3().setFromObject(model, true);
  const size = box.getSize(new T.Vector3()).length() || 1;
  wrap.scale.setScalar(2 / size);
  wrap.position.copy(box.getCenter(new T.Vector3())).multiplyScalar(-2 / size);
  const helper = new T.SkeletonHelper(model);
  helper.visible = false;
  scene.add(helper);
  const mixer = new T.AnimationMixer(model);
  const meshes = new Map<T.Mesh, T.Material | T.Material[]>(),
    materials = new Set<T.Material>(),
    textures = new Set<T.Texture>();
  const flat = new Map<T.Material, T.Material>();
  const clay = new T.MeshStandardMaterial({ color: 0xbfc6d1, side: T.DoubleSide });
  const wire = new T.MeshBasicMaterial({ color: 0x79e8cf, wireframe: true });
  const normals = new T.MeshNormalMaterial({ side: T.DoubleSide });
  let triangles = 0,
    vertices = 0,
    bones = 0;
  model.traverse((o) => {
    if (o instanceof T.Bone) bones++;
    if (!(o instanceof T.Mesh)) return;
    meshes.set(o, o.material);
    const g = o.geometry;
    vertices += g.attributes.position.count;
    triangles += Math.floor((g.index?.count ?? g.attributes.position.count) / 3);
    for (const mat of [o.material].flat()) {
      if (materials.has(mat)) continue;
      materials.add(mat);
      for (const v of Object.values(mat)) if (v instanceof T.Texture) textures.add(v);
      flat.set(
        mat,
        new T.MeshBasicMaterial({
          map: mat.map ?? null,
          color: mat.color ?? 0xffffff,
          vertexColors: mat.vertexColors,
          side: mat.side,
          transparent: mat.transparent,
          alphaTest: mat.alphaTest,
          opacity: mat.opacity,
        }),
      );
    }
  });
  const dims = [
    ...new Set(
      [...textures]
        .filter((t) => t.image)
        .map((t) => (t.image as ImageBitmap).width + '×' + (t.image as ImageBitmap).height),
    ),
  ];
  const stats = [
    number.format(triangles) + ' треуг.',
    number.format(vertices) + ' вершин',
    materials.size + ' мат.',
    bones + ' костей',
    ...dims,
  ].join(' · ');
  return {
    scene,
    mixer,
    clips: data.animations,
    stats,
    mode(index: number) {
      helper.visible = index === 5;
      meshes.forEach((orig, mesh) => {
        mesh.material =
          index === 1
            ? Array.isArray(orig)
              ? orig.map((m) => flat.get(m)!)
              : flat.get(orig)!
            : index === 2
              ? clay
              : index === 3
                ? wire
                : index === 4
                  ? normals
                  : orig;
      });
    },
    dispose() {
      mixer.stopAllAction();
      mixer.uncacheRoot(model);
      helper.dispose();
      model.traverse((o) => {
        if (o instanceof T.Mesh || o instanceof T.Line || o instanceof T.Points) o.geometry.dispose();
        if (o instanceof T.SkinnedMesh) o.skeleton.dispose();
      });
      for (const m of [...materials, ...flat.values(), wire, normals, clay]) m.dispose();
      for (const t of textures) {
        t.dispose();
        (t.image as ImageBitmap)?.close?.();
      }
    },
  };
}
type Prepared = ReturnType<typeof prepare>;
type Playback = { clip: number; play: boolean; loop: boolean; rate: number; time: number };
function mount(
  canvas: HTMLCanvasElement,
  models: Prepared[],
  playback: Playback,
  onTime: (t: number) => void,
) {
  const renderer = new T.WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  const perspective = new T.PerspectiveCamera(36, 1, 0.01, 500);
  const ortho = new T.OrthographicCamera(-1, 1, 1, -1, 0.01, 500);
  let camera: T.PerspectiveCamera | T.OrthographicCamera = perspective;
  let controls: OrbitControls<T.PerspectiveCamera | T.OrthographicCamera> = new OrbitControls(camera, canvas);
  let width = 1,
    height = 1,
    frame = 0,
    last = 0,
    dirty = true;
  const change = () => {
    dirty = true;
  };
  controls.addEventListener('change', change);
  function view(id: string) {
    controls.target.set(0, 0, 0);
    camera.position
      .fromArray(views[id])
      .normalize()
      .multiplyScalar(3.6 / Math.min(1, width / height));
    camera.zoom = 1;
    camera.updateProjectionMatrix();
    controls.update();
    dirty = true;
  }
  function resize() {
    width = Math.max(1, canvas.clientWidth / models.length);
    height = Math.max(1, canvas.clientHeight);
    renderer.setSize(width * models.length, height, false);
    const ratio = width / height;
    perspective.aspect = ratio;
    perspective.updateProjectionMatrix();
    ortho.right = Math.max(1, ratio) * 1.12;
    ortho.left = -ortho.right;
    ortho.top = ortho.right / ratio;
    ortho.bottom = -ortho.top;
    ortho.updateProjectionMatrix();
    dirty = true;
  }
  resize();
  view('Спереди');
  const observer = new ResizeObserver(resize);
  observer.observe(canvas);
  const duration = Math.max(0, ...models.map((m) => m.clips[playback.clip]?.duration ?? 0));
  function animate(now: number) {
    frame = requestAnimationFrame(animate);
    const delta = Math.min((now - last) / 1000, 0.1);
    last = now;
    controls.update(delta);
    if (playback.play && duration) {
      playback.time += delta * playback.rate;
      if (playback.time >= duration) {
        if (playback.loop) playback.time %= duration;
        else {
          playback.time = duration;
          playback.play = false;
        }
      }
      dirty = true;
    }
    if (!dirty) return;
    dirty = false;
    onTime(playback.time);
    renderer.setScissorTest(true);
    models.forEach((m, i) => {
      const clip = m.clips[playback.clip];
      if (clip) {
        m.mixer.clipAction(clip).paused = false;
        m.mixer.setTime((playback.time * clip.duration) / duration || 0);
      }
      renderer.setViewport(i * width, 0, width, height);
      renderer.setScissor(i * width, 0, width, height);
      renderer.render(m.scene, camera);
    });
  }
  frame = requestAnimationFrame(animate);
  return {
    view,
    change,
    duration,
    spin(value: boolean) {
      controls.autoRotate = value;
    },
    projection(value: boolean) {
      const old = controls;
      camera = value ? ortho : perspective;
      camera.position.copy(old.object.position);
      camera.quaternion.copy(old.object.quaternion);
      old.dispose();
      controls = new OrbitControls(camera, canvas);
      controls.target.copy(old.target);
      controls.autoRotate = old.autoRotate;
      controls.addEventListener('change', change);
      controls.update();
      dirty = true;
    },
    dispose() {
      cancelAnimationFrame(frame);
      observer.disconnect();
      controls.dispose();
      renderer.dispose();
    },
  };
}
export default function ModelStudio({ source, choices }: { source: ModelSource; choices: ModelSource[] }) {
  const [compare, setCompare] = useState(''),
    [mode, setMode] = useState(0),
    [spin, setSpin] = useState(false),
    [ortho, setOrtho] = useState(false);
  const [models, setModels] = useState<Prepared[]>([]),
    [error, setError] = useState('');
  const canvas = useRef<HTMLCanvasElement>(null),
    engine = useRef<ReturnType<typeof mount> | null>(null);
  const [clip, setClip] = useState(0),
    [time, setTime] = useState(0),
    [playing, setPlaying] = useState(false);
  const [loop, setLoop] = useState(true),
    [rate, setRate] = useState(1);
  const playback = useRef<Playback>({ clip: 0, play: false, loop: true, rate: 1, time: 0 });
  const second = choices.find((c) => c.asset.id === compare);
  useEffect(() => {
    const controller = new AbortController(),
      loaded: Prepared[] = [];
    setModels([]);
    setError('');
    setPlaying(false);
    setClip(0);
    setTime(0);
    async function load() {
      for (const m of second ? [source, second] : [source]) {
        const bytes = await readModel(m.scope, m.asset, controller.signal);
        checkModel(bytes);
        const manager = new T.LoadingManager().setURLModifier((url) => {
          if (!url.startsWith('blob:')) throw Error('Внешние ресурсы отключены.');
          return url;
        });
        const data = prepare(await new GLTFLoader(manager).parseAsync(bytes, ''));
        if (controller.signal.aborted) {
          data.dispose();
          return;
        }
        loaded.push(data);
      }
      setModels(loaded);
    }
    void load().catch((e) => {
      if (!controller.signal.aborted) setError(String(e));
    });
    return () => {
      controller.abort();
      loaded.forEach((m) => m.dispose());
    };
  }, [source.asset.id, second?.asset.id]);
  useEffect(() => {
    if (!models.length) return;
    const state = playback.current;
    state.clip = clip;
    state.play = false;
    state.time = 0;
    models.forEach((m) => {
      m.mixer.stopAllAction();
      if (m.clips[clip])
        m.mixer.clipAction(m.clips[clip]).setLoop(T.LoopOnce, 1).play().clampWhenFinished = true;
    });
    try {
      engine.current = mount(canvas.current!, models, state, (t) => {
        setTime(t);
        setPlaying(state.play);
      });
    } catch {
      setError('Не удалось создать 3D-контекст. Проверьте поддержку WebGL 2.');
    }
    return () => {
      engine.current?.dispose();
      engine.current = null;
    };
  }, [models, clip]);
  useEffect(() => {
    models.forEach((m) => m.mode(mode));
    engine.current?.change();
  }, [mode, models, clip]);
  useEffect(() => {
    engine.current?.spin(spin);
  }, [spin, models, clip]);
  useEffect(() => {
    engine.current?.projection(ortho);
  }, [ortho, models, clip]);
  const clips = models.reduce<T.AnimationClip[]>(
    (list, m) => (m.clips.length > list.length ? m.clips : list),
    [],
  );
  const duration = Math.max(0, ...models.map((m) => m.clips[clip]?.duration ?? 0));
  function seek(t: number) {
    playback.current.time = t;
    engine.current?.change();
  }
  return (
    <>
      <div className="studio-bar">
        {modes.map((name, i) => (
          <button type="button" key={name} aria-pressed={i === mode} onClick={() => setMode(i)}>
            {name}
          </button>
        ))}
        {!!choices.length && (
          <select
            aria-label="Сравнить с моделью"
            value={compare}
            onChange={(e) => setCompare(e.target.value)}
          >
            <option value="">Сравнить с…</option>
            {choices.map((m) => (
              <option key={m.asset.id} value={m.asset.id}>
                {m.label} · {m.asset.id.slice(0, 8)}
              </option>
            ))}
          </select>
        )}
      </div>
      <div className="studio-stage" data-pair={!!second}>
        <canvas ref={canvas} aria-label="Модель. Вращение мышью, масштаб колесом, сдвиг правой кнопкой." />
        {(!models.length || error) && <p role="status">{error || 'Загружаем геометрию и материалы…'}</p>}
        <div className="studio-facts">
          {models.map((m, i) => (
            <div key={i}>
              <strong>{i ? 'B · ' + second?.label : 'A · ' + source.label}</strong>
              <br />
              {m.stats}
            </div>
          ))}
        </div>
      </div>
      <div className="studio-bar">
        {Object.keys(views).map((id) => (
          <button type="button" key={id} onClick={() => engine.current?.view(id)}>
            {id}
          </button>
        ))}
        <button type="button" aria-pressed={ortho} onClick={() => setOrtho(!ortho)}>
          Ортография
        </button>
        <button type="button" aria-pressed={spin} onClick={() => setSpin(!spin)}>
          Автовращение
        </button>
      </div>
      {!!clips.length && (
        <div className="studio-bar">
          <select aria-label="Анимация" value={clip} onChange={(e) => setClip(Number(e.target.value))}>
            {clips.map((c, i) => (
              <option key={i} value={i}>
                {c.name || 'Клип ' + (i + 1)}
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={() => {
              if (time >= duration) seek(0);
              playback.current.play = !playing;
              setPlaying(!playing);
            }}
          >
            {playing ? 'Пауза' : 'Играть'}
          </button>
          {[-1, 1].map((n) => (
            <button
              type="button"
              key={n}
              onClick={() => {
                playback.current.play = false;
                seek(T.MathUtils.clamp(time + n / 30, 0, duration));
              }}
            >
              {n < 0 ? '−' : '+'} 1/30 с
            </button>
          ))}
          <input
            aria-label="Позиция"
            type="range"
            min={0}
            max={duration}
            value={time}
            step="any"
            onChange={(e) => seek(+e.target.value)}
          />
          <span>
            {time.toFixed(2)} / {duration.toFixed(2)} с
          </span>
          <select
            aria-label="Скорость"
            value={rate}
            onChange={(e) => setRate((playback.current.rate = +e.target.value))}
          >
            {[0.25, 0.5, 1, 1.5, 2].map((n) => (
              <option key={n} value={n}>
                {n}×
              </option>
            ))}
          </select>
          <button type="button" aria-pressed={loop} onClick={() => setLoop((playback.current.loop = !loop))}>
            Цикл
          </button>
        </div>
      )}
    </>
  );
}
