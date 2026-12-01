# Trio Faz 2 ve Faz 3 tasarımı

Tarih: 2026-12-01
Durum: Kullanıcı 2026-12-01 tarihinde tasarımı onayladı. Plan ve uygulama için ek ara onay beklenmeyecek.
Uygulama durumu: 2026-12-01 tarihinde `trio-automation` dalında uygulandı; üç inceleme turundan sonra onaylandı. Kabul edilen sapmalar ve doğrulanmamış noktalar planın Execution record bölümündedir.

## Amaç

Faz 2, router'ın seçtiği rolleri ayrı bağlamda çalışan gerçek model çağrılarına bağlar. Faz 3, tamamlanan işlerin ölçümlerini ve kullanıcı tarafından onaylanan proje notlarını sonraki işlerde kullanır. Mevcut Faz 1 davranışı ve faz onayları korunur.

## Seçilen yaklaşım

İki yaklaşım değerlendirildi:

1. Bütün alt ajanlar sohbetin seçili modelini kullanır. Ayrı model ayarı gerektirmez; rol bazında model seçilemez.
2. Her rol için provider ve model seçilir. Ek ayar gerekir; araştırma ve inceleme farklı modellerle çalışabilir.

Kullanıcı ikinci yaklaşımı seçti. Mevcut provider kayıtları, model listeleri ve kimlik bilgisi deposu kullanılır. Yeni provider bağlantı türü veya ikinci bir API anahtarı deposu eklenmez.

Kullanıcı, Suggest modunun mevcut izin modunu izlemesini seçti: Suggest yalnız akışı adlandırır; Ask normal araç onayı ister, Allow ayrıca delegasyon onayı istemez. Rol ataması veya Auto modu araç yetkisini yükseltmez.

Kullanıcı proje şablonlarının ayrıntısını uygulayıcıya bıraktı. Tercihim proje iş akışı şablonlarıdır. Yeni proje iskeleti üretmek, mevcut projelerdeki Trio otomasyonu için gerekmiyor.

Aşağıdaki çalışma sınırları ve öğrenme akışı tasarım onayına sunulan önerilerdir.

## Faz 2: gerçek alt ajanlar

### Rol ve model ayarları

Extensions içindeki Trio kartına alt ajan anahtarı ve beş rolün model seçimi eklenir: araştırma, mimari, uygulama, inceleme ve test. Arayüz metinleri İngilizce kalır.

Her rol için mevcut provider listesi ve o provider'ın model listesi kullanılır. Atama yapılmayan rol sohbetin seçili provider ve modelini kullanır. Kullanıcı açık bir atama yaptıysa bağlantı veya kimlik bilgisi hatasında sessizce başka modele geçilmez. Hata ana ajana ve kullanıcıya bildirilir.

Ayarlar serde varsayılanlarıyla eski config dosyalarını yükler. Provider anahtarları ve model adları saklanır; kimlik bilgileri Trio ayarlarına kopyalanmaz.

### Çalıştırma

Ana ajana rol ve görev özeti alan bir alt ajan aracı sunulur. Mevcut ajan döngüsü yeni bir `ProviderRequest` ve yeni mesaj listesiyle çalıştırılır. Üst sohbet geçmişi, gizli düşünce içeriği ve başka alt ajanların mesajları otomatik aktarılmaz.

Alt ajan kendi görevi, proje yolu, rol talimatı ve seçilen skill adlarıyla başlar. Koleksiyonda ilgili role ait ajan tanımı bulunursa güvenli biçimde skill dizini içinden okunur. Tanım yoksa sabit rol talimatı kullanılır. Ajan tanımı araç yetkisi, provider veya çalışma bütçesini değiştiremez.

İlk uygulamada alt ajan çağrısı sonucunu bekleyen bir araç çağrısıdır. Çalışma mevcut Tasks görünümünde izlenir ve durdurulabilir. Ana model sonuç gelmeden aynı araç çağrısına devam etmez. Ayrı işletim sistemi süreci veya yeni bir sunucu açılmaz. Uygulama genelinde aynı anda en fazla dört alt ajan çalışır; üst sınır mevcut sohbet tasarımıyla korunur.

Alt ajan raporu ana ajana araç sonucu olarak döner. Raporun başarı, hata ve iptal durumları ayrılır. Rapor doğrulanmış kanıt yerine geçirilmez; ana ajan sonuçları ve dosya değişikliklerini kontrol eder.

Her çalışma kendi kimliğini, üst çalışma kimliğini, mesaj listesini, iptal token'ını ve etkinlik akışını taşır. Bu çalışma bağlamı mevcut ajan döngüsüne verilir; ikinci bir araç çalıştırma döngüsü yazılmaz. Böylece eski sohbet tasarımının çalışma kimliği önkoşulu karşılanır.

Alt ajanların ayrıntılı model mesajları ana modelin sohbet geçmişine eklenmez. Kullanıcı, üst ajanın delegasyon etkinliği altında alt ajanın ilerlemesini ve onay kartlarını görür. Tasks çıktısı rol ve son raporu da gösterir. Her alt ajanın onay kimliğine çalışma kimliği eklenir. Provider'ın kendi araç çağrı kimliği değiştirilmez. Böylece aynı provider çağrı kimliğini üretse bile üst ajan ve alt ajan onayları çakışmaz. Yeni etkinlik alanları eski kayıtlar için serde varsayılanlarıyla yüklenir.

Alt ajan kendi, üst ajanın veya başka alt ajanların görev kayıtlarını ve arka plan işlerini okuyamaz ve durduramaz. İlk uygulamada task yönetimi araçları alt ajanlara sunulmaz ve zorlanan çağrılar da reddedilir. Shell komutları alt ajandan bağımsız arka plan işine dönüştürülmez; alt ajanın süre ve iptal sınırları içinde ön planda izlenir. Böylece test komutu çalışabilir ve çıktısı kaybolmaz.

### Yetki ve sınırlar

- Alt ajan üst ajanın proje sınırını, izin modunu ve iptalini devralır. Daha geniş izin isteyemez.
- Araştırma, mimari ve inceleme rolleri yalnız dosya okuma, listeleme, arama ve skill okuma araçlarını kullanır. Shell, yazma ve MCP araçları bu rollere verilmez. Kısıt yalnız araç şemasında değil, araç çalıştırma katmanında da denetlenir.
- Uygulama ve test rolleri mevcut izin/onay mekanizmasını kullanır. Yeni bir otomatik izin yolu eklenmez.
- Alt ajan başka alt ajan başlatamaz. İç içe çağrı derinliği birdir.
- Bir üst turn en fazla altı alt ajan çağrısı başlatır. Her alt ajan en fazla sekiz model turu, on altı araç çağrısı ve 180 saniye etkin çalışma süresi kullanır. İnsan onayı beklenen süre bu sayaca katılmaz. Provider yanıtı ve araç çalışma süresi sayaca katılır.
- Üst turn ve alt ajanların toplam araç çağrısı bütçesi mevcut 100 çağrı sınırını aşmaz. Alt ajanlar birlikte en fazla 64 araç çağrısı kullanabilir; ana ajanın bütçesini tek başlarına tüketemezler. Alt ajan çıktısı modelin desteklediği sınır ile 8192 token'ın küçüğünü kullanır.
- Mevcut Tasks kapasitesi doluysa yeni çalışma hata döner; çalışan iş iptal edilerek yer açılmaz.
- Trio veya alt ajan anahtarı kapalıysa alt ajan aracı sunulmaz ve çağrı zorlanırsa çalıştırılmaz.

Faz onayı yalnız kullanıcının ana sohbet mesajından alınır. Alt ajan raporu veya alt ajanın yazdığı bir metin faz onayı sayılmaz. Mevcut proje içi faz dosyaları güvenlik sınırı değildir; proje yazma yetkisi olan bir süreç bunları değiştirebilir.

## Faz 3: proje öğrenmeleri ve ölçümler

### Veri sınırı

Trio kartında ayrı bir öğrenme ve ölçüm anahtarı bulunur. Varsayılanı açıktır; Trio ana anahtarı kapalıysa çalışmaz. Kullanıcı bu anahtarı kapattığında kayıtları silmeden öğrenme ve ölçüm toplamayı durdurabilir.

Veriler yalnız açık projenin `.barry/trio` dizininde tutulur. Global skill dosyaları, `AGENTS.md` ve kullanıcı hesabındaki talimatlar değiştirilmez. Yeni bir eğitim veya embedding servisi kullanılmaz.

Ölçümler model çağrısı, araç çağrısı, süre, raporlanan token kullanımı ve çalışma sonucunu içerir. Provider bir kullanım alanını bildirmiyorsa alan bilinmiyor olarak saklanır; sıfır veya tahmin edilmiş ücret yazılmaz. Alt ajan kullanımı ayrı saklanır. Bir toplam gösterilirse aynı kullanım iki kez sayılmaz. Sohbetin context göstergesi son ana model isteğini gösterir; alt ajan token'ları bu göstergeye eklenmez.

Kod değişikliği ölçümleri mevcut git çalışma ağacının önceki ve sonraki durumuna dayanabilir. Bunlar çalışma ağacı farkı olarak adlandırılır; başka süreçlerin değişiklikleri alt ajanın kazancı gibi sunulmaz. Baseline olmadan tasarruf yüzdesi veya ponytail kazancı hesaplanmaz.

### Öğrenme akışı

Başarılı doğrulamadan sonra ana ajan, kurulu GSD öğrenme skill'i varsa onu kullanarak kısa öğrenme önerileri çıkarabilir. Kurulu değilse mevcut rol talimatıyla aynı kayıt biçimini üretir. Skill adı registry'den doğrulanır; olmayan bir skill adı uydurulmaz.

Öneri; kısa bir proje kuralı, ilgili faz ve dayandığı kanıt referansından oluşur. Ham sohbet dökümü, araç çıktıları, kimlik bilgileri ve dosya içerikleri otomatik öğrenme kaydına kopyalanmaz. Kaydedilecek metin kullanıcıya gösterilir.

Yeni öneriler beklemede kalır. Kullanıcı Trio kartından kabul eder veya reddeder. Yalnız kabul edilen kayıtlar sonraki işlerde proje önerisi olarak kullanılır. Faz onayı, kullanıcıya gösterilmemiş öğrenme önerisini kabul etmiş sayılmaz.

Öneriler proje kuralı veya iş akışı şablonu olabilir. İş akışı şablonu, görev türü ve fazla ilişkilendirilmiş kısa bir kontrol listesidir. En fazla sekiz adım içerir; toplam metin sınırı yine 500 karakterdir. Kullanıcı şablonu kabul etmeden sonraki işlerde kullanılmaz. Şablonlar yeni proje dosyaları oluşturmaz ve shell komutu çalıştırmaz.

Proje kuralları ve iş akışı şablonları görev türüne ve fazına göre seçilir. Yalnız ana ajanın prompt'una, veri olarak sınırlandırılmış bir segmentte eklenir. Ana ajan ilgili noktaları alt ajanın görev özetine aktarabilir. Modelden otomatik komut çalıştırması veya izinleri değiştirmesi istenmez. En fazla üç kayıt, toplam 1200 karakter gönderilir.

En fazla 100 çalışma özeti ve 100 öğrenme kaydı saklanır. Her öneri metni en fazla 500 karakterdir. Yinelenen öneriler birleştirilir. Bozuk kayıt veya yazma hatası sohbeti durdurmaz; hata görünür olur ve mevcut dosya sessizce boş bir dosyayla değiştirilmez.

Trio kapalıyken otomatik öğrenme çıkarımı, metrik yazımı ve öneri enjeksiyonu yapılmaz. Öğrenme anahtarı kapalıyken mevcut kayıtlar silinmez; yeni öneri ve otomatik bağlam eklenmez.

## Kabul koşulları

- Farklı rollere atanmış iki sahte provider ile doğru modelin çağrıldığı ve geçmişin taşınmadığı test edilir.
- Alt ajan gerçek provider arayüzünü ve mevcut araç döngüsünü kullanır; yalnız rol metni eklenerek uygulanmış sayılmaz.
- Salt okunur rolün yazma, shell, MCP ve alt ajan çağrıları zorlanarak engellendiği test edilir.
- Kullanıcı onayı, iptal, süre aşımı, dolu Tasks kapasitesi ve toplam çağrı bütçesi test edilir.
- Alt ajan hatası ana turn'ü düşürmez. Kullanıcı iptali çalışan alt ajana ulaşır.
- Eski config yükleme ve rol atamalarının kaydetme/yükleme testleri geçer.
- Öğrenme kayıtlarının proje dışına çıkmadığı, bekleyen kayıtların prompt'a girmediği ve kabul edilenlerin bütçe içinde seçildiği test edilir.
- Bozuk kayıt, eşzamanlı yazma, bilinmeyen kullanım ve yinelenen öneri testleri geçer.
- Trio kapalıyken önceki prompt ve dosya yan etkileri değişmez.
- Workspace testleri, fmt, uyarısız clippy ve üretim frontend derlemesi geçer. Yeni akış bağımsız incelemeden geçer.

## Kapsam dışında

Ayrı ajan sunucusu, çok seviyeli ajan ağacı, rol başına yeni kimlik bilgisi deposu, global otomatik skill düzenleme, model eğitimi ve ölçülmemiş maliyet tasarrufu iddiaları bu fazlara eklenmez.
