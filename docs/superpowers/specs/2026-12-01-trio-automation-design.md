# Trio Otomasyon Sistemi Tasarımı (superpowers + GSD + ponytail)

Tarih: 2026-12-01
Durum: Faz 1 uygulandı ve otomatik kontroller geçti. Canlı masaüstü kontrolü yapılmadı.

## 1. Amaç ve niyet

Barry Harness içinde, kullanıcı tek cümle yazdığında üç skill koleksiyonu (superpowers, GSD, ponytail) çakışmadan, kullanıcıya hiçbir işlem yaptırmadan, görevin türüne göre doğru olanı devreye girsin. Kullanıcı ne istediğini söyler; sistem hangi koleksiyonu, hangi fazda, hangi agent ile kullanacağına kendisi karar verir.

## 2. Hedefler / hedef olmayanlar

**Hedefler:**
- Otomatik yönlendirme: görev türü (hızlı düzeltme / özellik / araştırma / doküman / release) sistem tarafından sınıflandırılır.
- Çakışmasız kompozisyon: her koleksiyon kendi en güçlü olduğu seviyeye oturur.
- Ayarlar > Uzantılar'dan tek anahtarla açılıp kapatılır; koleksiyon bazında seçilebilir.
- Faz durumu kalıcıdır: oturum kapanıp açılsa da `STATE.md` üzerinden devam eder.

**Hedef olmayanlar:**
- Koleksiyon içeriklerini yeniden yazmak. Üçü de kendi kurallarıyla kullanılır; sistem sadece sıralama ve atama yapar.
- Model-agnostik soyutlama katmanı. Barry'nin kendi provider soyutlaması yeterli.

## 3. Kompozisyon modeli: katmanlar, aynı anda

Üç koleksiyon aynı işi yapmaya çalıştığı için çakışıyorlar. Çözüm: seviye bazlı sahiplik. Her seviyede tek sahip var, diğerleri ona hizmet eder.

| Seviye | Sahip | Destekçi | Kural |
|---|---|---|---|
| Proje / milestone | **GSD** | ponytail (kod zevki) | Spec, roadmap, faz durumu GSD artefaktlarında |
| Özellik / faz içi | **Superpowers** | — | brainstorming → writing-plans → TDD döngüsü fazın içinde çalışır |
| Kod yazımı | **Ponytail** | — | Her implement adımında ladder zorunlu; asla validation kesmez |
| Araştırma | herhangi | `delegate_research` | Sahip koleksiyonun araştırma skill'i varsa o, yoksa boş |
| İnceleme | iki katman | — | 1. ponytail-review (diff, kod kalitesi) → 2. requesting-code-review (spec uyumu) |

**Çakışma çözümü** — aynı seviyeye iki koleksiyon talip olduğunda:

1. Planlama: GSD plan-phase kazanan (faz/milestone düzeyi); superpowers writing-plans fazın içindeki özellik planını yazar. İkisi farklı derinlikler, üst üste binmez.
2. Doğrulama: GSD verify faz kapısını kapatır (insan walkthrough); superpowers verification-before-completion task iddiasından önce kanıt ister. İkisi de çalışır, farklı noktalar.
3. Debug: superpowers systematic-debugging. GSD'nin forensics'i yalnız oturum sonu analizinde.
4. Kod stili: her yerde ponytail. Implement eden her agent (subagent dahil) ponytail SKILL.md ile çalışır.

## 4. Mimari

### 4.1 Bileşenler

```
┌─────────────────────────────────────────────┐
│  Extensions sekmesi                          │
│  ┌─────────────────────────────────────┐    │
│  │ Trio Automation kartı                │    │
│  │  [●] Açık/Kapalı  (master anahtar)   │    │
│  │  [✓] superpowers                     │    │
│  │  [✓] GSD                             │    │
│  │  [✓] ponytail                        │    │
│  │  Otomasyon düzeyi: öner / sessiz uygula │  │
│  └─────────────────────────────────────┘    │
├─────────────────────────────────────────────┤
│  trio-router (yeni crate)                    │
│  - Classifier: görev türü sınıflandırma      │
│  - Phase state: .barry/trio/STATE.md         │
│  - Injector: system prompt'a segment ekleme  │
│  - Gates: faz geçiş kilitleri                │
├─────────────────────────────────────────────┤
│  bh-ext (mevcut): skill discovery + catalog  │
│  agent altyapısı (faz 2'de): subagent spawn  │
└─────────────────────────────────────────────┘
```

### 4.2 Router döngüsü

Her kullanıcı mesajında:

1. **Sınıflandır** — mesaj + oturum bağlamı → görev türü (`quick-fix`, `feature`, `research`, `docs`, `release`) + aktif faz. Ucuz model çağrısı; sağlanamazsa heuristik (anahtar kelimeler + faz durumu).
2. **Durumu güncelle** — `.barry/trio/STATE.md` (GSD `STATE.md` ile uyumlu; quick-fix'te yazılmaz).
3. **Seç** — matrix'ten: bu tür + faz için hangi skill'ler, hangi agent rolü.
4. **Enjekte et** — seçilen skill'ler + faz talimatı + agent rolü system prompt segment olarak.
5. **Kilitle** — faz çıkış kapısı: model "bitti" iddiasında bulunursa kapı koşulu kanıtı olmadan geçmez (önce test sonucu, sonra review temiz).

### 4.3 Agent atama

Skill klasörü taramasından iki registry üretilir (`trio refresh` ya da skill değişiminde otomatik):

- **Skill registry:** ad, koleksiyon, tetikleyiciler, hangi fazda kullanılır.
- **Agent registry:** her skill'in kendi `agents/` klasörü varsa tanımları oradan alınır (koleksiyonların kendi subagent'ları); yoksa Barry'nin sabit rol preset'ine düşer.

| Rol | Varsayılan kaynak | Kullanım fazı |
|---|---|---|
| Araştırma | koleksiyonun kendi agent'ı, yoksa `delegate_research` | spec, plan |
| Mimari | `delegate_architect` | spec, plan |
| Uygulama | inline ya da `delegate_code` (ayara bağlı) | execute |
| İnceleme | koleksiyonun review agent'ı, yoksa `delegate_review` | review |
| Test | `delegate_test` | execute |
| Orkestratör | main agent (router'ın kendisi) | tümü |

### 4.4 Ayarlar UI

Extensions sekmesinde "Trio" kartı. İçinde: master aç/kapa, üç koleksiyon toggle'ı, otomasyon düzeyi (öner / sessiz uygula), "kullanıcıya sor" seçeneği. Kart kapanınca Barry saf sohbet moduna döner: hiçbir skill otomatik yüklenmez, user `/skill` ile elle çağırır.

## 5. Uygulama fazları

**Faz 1 — Temel otomasyon (subagent'sız):** trio-router crate'i, classifier (heuristik), prompt injection hook'u, faz durumu, Extensions kartı, üç koleksiyonun paketlenmesi. Uygulama tek main agent loop'unda faz takibiyle.

**Faz 2 — Gerçek subagent'lar:** Barry'ye subagent spawn tool'u (bh-tools ya da yeni crate): fresh context, kısıtlı araç seti, parent'a rapor. Router'ın execute fazı bunları kullanır.

**Faz 3 — Öğrenme:** GSD extract-learnings + ponytail ölçümleri geri besleme: proje şablonları, başına otomatik öneriler.

## 6. Riskler ve açık kararlar

- **Classifier doğruluğu:** heuristik ucuz ama hatalı; yanlış sınıflandırma gereksiz ağır pipeline başlatır. Çözüm: otomasyon düzeyi "öner" seçeneğinde router kararını kullanıcıya gösterir, tek tıkla değiştirilir.
- **Token maliyeti:** üç koleksiyon + faz artefaktları bağlamı büyütür. Router faz başına yalnız o fazın skill'ini yükler, faz kapanınca çıkarır.
- **GSD'nin Claude Code'a bağımlılığı:** GSD komutları (slash komutları) Barry'ye birebir taşınmaz; iş mantığı fazlar olarak router'a alınır, komut yüzeyi Barry'nin kendi UI'sine bağlanır. Ctsstc'nin SKILL.md dönüşümü referans alınır.
- **Kullanıcı denetimi:** "sessiz uygula" modunda bile faz geçişlerinde kullanıcı onayı kapısı kapatılamaz — bu bilinçli tasarım kararı: otomasyon kararı önerir, gates insan denetimini korur.

## 7. İlk adım

Faz 1'in implementation planı yazılacak: crate iskeleti, STATE.md formatı, matrix şeması, prompt injection noktası, Extensions kartı.
