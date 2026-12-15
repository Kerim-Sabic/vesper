use super::*;
fn title(ui: &mut Ui, s: &str, t: Theme) {
    ui.label(RichText::new(s).font(heavy(23.)).color(t.text));
}
fn hint(ui: &mut Ui, s: &str, t: Theme) {
    ui.label(RichText::new(s).size(14.).color(t.sub));
}
fn act(ui: &mut Ui, s: &str, t: Theme) -> bool {
    let b = Button::new(RichText::new(s).font(medium(15.)).color(t.on))
        .fill(t.primary)
        .corner_radius(10);
    ui.add_sized([ui.available_width(), 39.], b).clicked()
}
fn devices(ui: &mut Ui, label: &str, device: &mut Option<String>, all: &[String]) {
    ui.label(RichText::new(label).font(medium(14.)));
    ComboBox::from_id_salt(label)
        .selected_text(clip(device.as_deref().unwrap_or("Windows default"), 38))
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            ui.selectable_value(device, None, "Windows default");
            for entry in all {
                ui.selectable_value(device, Some(entry.clone()), clip(entry, 42))
                    .on_hover_text(entry);
            }
        });
}
fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut f = n as f64;
    for suffix in ["KiB", "MiB", "GiB", "TiB"] {
        f /= 1024.;
        if f < 1024. {
            return format!("{f:.1} {suffix}");
        }
    }
    format!("{n} B")
}
impl Desk {
    pub(super) fn panel(&mut self, ctx: &Context, t: Theme) {
        let pane = self.pane;
        if pane == Pane::None {
            return;
        }
        let max = (ctx.screen_rect().width() - 82.)
            .clamp(270., if pane == Pane::Preview { 660. } else { 390. });
        let frame = Frame::window(&ctx.style())
            .inner_margin(22)
            .corner_radius(18);
        let dialog=Modal::new(Id::new("controls")).frame(frame).show(ctx,|ui|{
            ui.set_width(max);
            let heading=match pane{
                Pane::Settings=>"Audio & profile",Pane::Friends=>"Friends",Pane::Join=>"Join a call",Pane::Layout=>"Layout",
                Pane::Camera=>"Choose a camera",Pane::Screen=>"Share your screen",Pane::Preview=>"Only you can see this",Pane::Contact=>"Save a friend",_=>""};
            ui.horizontal(|ui|{
                title(ui,heading,t);
                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                    if ui.button("Close").clicked(){self.dismiss();}
                });
            });
            ui.add_space(4.);
            ScrollArea::vertical().max_height(ctx.screen_rect().height()-154.).show(ui,|ui|{
                ui.set_min_width((max-14.).max(220.));
                match pane {
                    Pane::Settings=>{
                        let prev=self.prefs.input.clone();
                        ui.label("Display name");
                        if ui.add(TextEdit::singleline(&mut self.prefs.name).desired_width(f32::INFINITY).char_limit(28)).changed(){self.persist();}
                        ui.separator();
                        if self.call.phase==Phase::Home{
                            ui.label("Incoming call sound");
                            let custom = self.prefs.ringtone.is_some();
                            let silent = self.prefs.silent_calls;
                            let testing = self.demo_mic.as_ref().is_some_and(|d|!d.finished());
                            ui.horizontal_wrapped(|ui|{
                                if ui.selectable_label(!silent && !custom,"Dusk").clicked(){
                                    self.bell.stop();
                                    self.prefs.silent_calls=false;
                                    self.prefs.ringtone=None;
                                    self.sound=crate::ring::selected(&self.prefs);
                                    self.persist();
                                }
                                if ui.selectable_label(silent,"Silent").clicked(){
                                    self.bell.stop();
                                    self.sound=None;
                                    self.prefs.silent_calls=true;
                                    self.persist();
                                }
                                if custom && ui.selectable_label(!silent,"Custom").clicked(){
                                    self.bell.stop();
                                    self.prefs.silent_calls=false;
                                    self.sound=crate::ring::selected(&self.prefs);
                                    self.persist();
                                }
                            });
                            ui.horizontal_wrapped(|ui|{
                                if ui.add_enabled(!testing && self.sound.is_some(),Button::new("Preview")).clicked(){
                                    self.bell.play(self.sound.as_ref());
                                }
                                if ui.button("Choose WAV").clicked()&&!self.prefs.isolated&&let Some(path)=rfd::FileDialog::new().add_filter("PCM WAV", &["wav"]).pick_file(){
                                    match crate::ring::load(&path) {
                                        Ok(sound)=>{self.bell.stop();self.sound=Some(sound);self.prefs.silent_calls=false;self.prefs.ringtone=Some(path);self.persist();}
                                        Err(e)=>self.say(e.to_string()),
                                    }
                                }
                            });
                            if custom && !silent && self.sound.is_none(){hint(ui,"Sound unavailable. Choose another WAV or select Dusk.",t);}
                            ui.separator();
                        }
                        ui.add_enabled_ui(!self.call.mic&&self.demo_mic.as_ref().is_none_or(|d|d.finished()),|ui|devices(ui,"Microphone",&mut self.prefs.input,&self.devices.0));
                        if prev!=self.prefs.input{self.persist();}
                        if self.call.mic{
                            ui.add(ProgressBar::new(self.call.level).text("Mic level").fill(col(0x518a77)));
                            hint(ui,"Mute first to switch microphones.",t);
                        }else{hint(ui,"Noise removal is automatic. Your mic stays off until you turn it on.",t);}
                        if self.call.phase==Phase::Home{
                            let testing=self.demo_mic.as_ref().is_some_and(|x|!x.finished());
                            if ui.button(if testing{"Stop test"}else{"Test microphone · 4 seconds"}).clicked()&&!self.prefs.isolated {
                                self.bell.stop();self.demo_mic=if testing{None}else{Some(crate::player::MicTest::start(&self.prefs))};
                            }
                            if let Some(m)=&self.demo_mic{
                                let (s,meter)=m.meter.lock().unwrap().clone();
                                if !m.finished(){ui.add(ProgressBar::new(meter).desired_height(7.));}
                                hint(ui,&s,t);
                            }
                        }
                        let prev=self.prefs.output.clone();
                        let live=self.call.phase==Phase::Live;
                        ui.add_enabled_ui(!live,|ui|devices(ui,"Speakers",&mut self.prefs.output,&self.devices.1));
                        if prev!=self.prefs.output{self.persist();}
                        if live {hint(ui,"Change the speaker device between calls.",t);}
                        if ui.add(Slider::new(&mut self.prefs.volume,0.0..=1.5).text("Call volume").fixed_decimals(2)).changed(){
                            if let Some(v)=&self.call.voice{let _=v.control.send(Input::Volume(self.prefs.volume));}
                            self.persist();
                        }
                        ui.separator();
                        ui.label("Screen detail");
                        ui.horizontal_wrapped(|ui|{
                            for (h,label) in [(720,"720p"),(1080,"1080p"),(1440,"1440p"),(2160,"4K")]{
                                if ui.selectable_value(&mut self.prefs.resolution,h,label).changed(){self.persist();}
                            }
                        });
                        hint(ui,"Maximum capture size for your next share. Use headphones to prevent echoes.",t);
                        ui.separator();
                        let keys=crate::desktop::status();
                        if keys.contains("\"keys\":7"){hint(ui,"Ctrl + Alt + Shift  ·  M mute, H hang up, V show",t);}
                        else if !self.prefs.isolated{hint(ui,"Some global shortcuts are already in use.",t);}
                        hint(ui,concat!("Vesper  ",env!("CARGO_PKG_VERSION"),"   ·   Windows x64"),t);
                        if ui.button("Save third-party notices").clicked()&&!self.prefs.isolated
                            &&let Some(path)=rfd::FileDialog::new().set_file_name("Vesper notices.txt").save_file(){
                            use std::io::Write;
                            if let Err(e)=std::fs::File::create_new(path).and_then(|mut f|f.write_all(include_bytes!("../../third_party/Windows-notices.txt"))){
                                self.say(format!("Choose a new file. {e}"));
                            }
                        }
                    }
                    Pane::Join=>{
                        hint(ui,"Ask your friend to copy their invite code.",t);
                        let r=ui.add(TextEdit::singleline(&mut self.join).font(FontId::monospace(16.)).desired_width(f32::INFINITY).char_limit(130).hint_text("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX"));
                        if self.focus{r.request_focus();self.focus=false;}
                        if ui.button("Paste code").clicked(){
                            match arboard::Clipboard::new().and_then(|mut c|c.get_text()){
                                Ok(v)=>self.join=v.chars().take(130).collect(),
                                Err(_)=>self.say("Copy your friend’s code first."),
                            }
                        }
                        let ok=invite::Ticket::parse(&self.join);
                        if !self.join.is_empty()&&let Err(e)=&ok{hint(ui,&e.to_string(),t);}
                        ui.add_space(8.);
                        let enter=r.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter));
                        if (ui.add_enabled_ui(ok.is_ok(),|ui|act(ui,"Request to join",t)).inner||enter)&&ok.is_ok(){
                            self.begin(Start::Join(self.join.clone()),Mode::Online);
                        }
                    }
                    Pane::Friends=>{
                        if self.prefs.people.is_empty(){
                            hint(ui,"Invite a friend to a call. Choose Add friend while you’re connected to call them next time without a code.",t);
                        }else{
                            hint(ui,"Both people need Vesper open to receive a call.",t);
                        }
                        let mut dial=None;
                        for p in &self.prefs.people{
                            ui.separator();
                            ui.horizontal(|ui|{
                                ui.vertical(|ui|{
                                    ui.label(RichText::new(clip(&p.name,21)).font(medium(16.)));
                                    hint(ui,&format!("ID  {}",clip(&p.id,13)),t);
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                                    if ui.button("Call").clicked(){dial=Some(Start::Dial(p.id.clone(),p.route));}
                                });
                            });
                        }
                        if let Some(start)=dial{self.begin(start,Mode::Online);}
                    }
                    Pane::Contact=>{
                        if let Some((id,_))=&self.call.card {
                            ui.label(format!("{} sent a friend request.",self.call.remote));
                            hint(ui,&format!("Calling ID   {}",clip(id,20)),t);
                        }else{ui.label(format!("Add {}?",self.call.remote));}
                        hint(ui,"Share your calling ID. If you both accept, you can call again without codes and keep encrypted chat history on this PC.",t);
                        if self.call.offered{hint(ui,"Waiting for your friend to accept.",t);}
                        else if act(ui,if self.call.card.is_some(){"Accept request"}else{"Send request"},t){self.card();}
                    }
                    Pane::Layout=>{
                        for (index,name,h) in [(0,"Picture in picture","Keep your view in the corner."),(1,"Side by side","Give both views equal space."),(2,"Focus","Hide your own view while watching a friend.")]{
                            if ui.selectable_value(&mut self.prefs.layout,index,name).clicked(){self.persist();}
                            hint(ui,h,t);
                        }
                        if self.call.video.is_some()&&act(ui,if self.call.float{"Close floating video"}else{"Float above other apps"},t){
                            self.call.float=!self.call.float;self.pane=Pane::None;
                        }
                    }
                    Pane::Screen|Pane::Camera=>{
                        let cam=pane==Pane::Camera;
                        hint(ui,if cam{"Open a local camera preview first."}else{"Everything on the selected display will be visible after confirmation. Audio is microphone only."},t);
                        let mut chosen=None;
                        for source in self.sources.iter().filter(|s|s.camera==cam){
                            if ui.add_sized([max-14.,42.],Button::new(clip(&source.name,44))).on_hover_text(&source.name).clicked(){chosen=Some(source.clone());}
                        }
                        if !self.sources.iter().any(|s|s.camera==cam){ui.label(if cam{"No camera found."}else{"No compatible display found."});}
                        if let Some(s)=chosen{self.start_preview(s);}
                    }
                    Pane::Preview=>{
                        let (r,_)=ui.allocate_exact_size(vec2(max-14.,(ctx.screen_rect().height()*0.45).min(380.)),Sense::hover());
                        boxy(ui,r,12,col(0x0a0a0e),t.line);
                        if let Some(preview)=&self.call.local{
                            picture(ui,r,preview,false,12);
                            if act(ui,if self.call.pending_camera{"Share this camera"}else{"Share this display"},t){self.confirm();}
                        }else{text(ui,r.center(),Align2::CENTER_CENTER,"Opening preview…",medium(15.),WHITE);}
                    }
                    _=>()
                }
            });
        });
        if dialog.should_close() && self.pane == pane {
            self.dismiss();
        }
    }
    pub(super) fn chat(&mut self, ui: &mut Ui, r: Rect, t: Theme) {
        boxy(ui, r, 17, t.panel, t.line);
        let inner = r.shrink(15.);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
        );
        let ui = &mut child;
        ui.set_clip_rect(inner);
        ui.horizontal(|ui| {
            title(ui, "Chat", t);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    self.call.chat = false;
                }
                if ui.button("Send file").clicked()
                    && !self.prefs.isolated
                    && let Some(path) = rfd::FileDialog::new().pick_file()
                {
                    self.file_command(FileCmd::Send(path));
                }
            });
        });
        ui.add(
            TextEdit::singleline(&mut self.call.filter)
                .hint_text("Search messages and files")
                .desired_width(f32::INFINITY),
        );
        let filter = self.call.filter.to_lowercase();
        let height = (inner.bottom() - ui.cursor().top() - 52.).max(70.);
        let mut file_cmd = None;
        let mut react = None;
        ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .max_height(height)
            .show(ui, |ui| {
                if self.call.lines.is_empty() && self.call.transfers.is_empty() {
                    ui.add_space(height * 0.18);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Just the two of you").font(medium(18.)));
                        hint(ui, "Send a message or a file here.", t);
                    });
                }
                for m in self
                    .call
                    .lines
                    .iter()
                    .filter(|m| m.text.to_lowercase().contains(&filter))
                {
                    let who = if m.mine { "You" } else { &self.call.remote };
                    let name = format!(
                        "{}{}",
                        clip(who, 16),
                        if m.pending { "   ·   sending" } else { "" }
                    );
                    ui.label(
                        RichText::new(name)
                            .color(if m.mine { t.accent } else { t.sub })
                            .font(medium(13.)),
                    );
                    let resp = ui.add(Label::new(&m.text).wrap().selectable(true));
                    resp.context_menu(|ui| {
                        for k in ["Love", "Like", "Laugh", "Wow", ""] {
                            if ui
                                .button(if k.is_empty() { "Clear reaction" } else { k })
                                .clicked()
                            {
                                react = Some((m.id, k.to_string()));
                                ui.close_menu();
                            }
                        }
                    });
                    if !m.reaction.is_empty() {
                        hint(ui, &m.reaction, t);
                    }
                    ui.add_space(4.);
                }
                for f in self
                    .call
                    .transfers
                    .iter_mut()
                    .filter(|m| m.name.to_lowercase().contains(&filter))
                {
                    Frame::new()
                        .fill(t.well)
                        .inner_margin(10)
                        .corner_radius(12)
                        .show(ui, |ui| {
                            ui.set_min_width((inner.width() - 36.).max(145.));
                            ui.label(RichText::new(clip(&f.name, 29)).font(medium(14.)))
                                .on_hover_text(&f.name);
                            hint(ui, &format!("{}   ·   {}", bytes(f.size), f.status), t);
                            if !f.finished && !f.verifying {
                                if f.accepted {
                                    ui.add(
                                        ProgressBar::new((f.bytes as f32) / (f.size.max(1) as f32))
                                            .desired_width(ui.available_width())
                                            .desired_height(5.),
                                    );
                                }
                                ui.horizontal(|ui| {
                                    if !f.accepted {
                                        if ui.button("Save as…").clicked()
                                            && !self.prefs.isolated
                                            && let Some(path) = rfd::FileDialog::new()
                                                .set_file_name(&f.name)
                                                .save_file()
                                        {
                                            if path.exists() {
                                                f.status =
                                                    "Choose a new name. Existing files are kept."
                                                        .into();
                                            } else {
                                                f.accepted = true;
                                                f.status = "Opening file…".into();
                                                file_cmd =
                                                    Some(FileCmd::Accept(f.id.clone(), path));
                                            }
                                        }
                                    } else if ui
                                        .button(if f.paused { "Resume" } else { "Pause" })
                                        .clicked()
                                    {
                                        file_cmd = Some(if f.paused {
                                            FileCmd::Resume(f.id.clone())
                                        } else {
                                            FileCmd::Pause(f.id.clone())
                                        });
                                    }
                                    if ui
                                        .button(if f.accepted { "Cancel" } else { "Decline" })
                                        .clicked()
                                    {
                                        file_cmd = Some(FileCmd::Cancel(f.id.clone()));
                                    }
                                });
                            }
                        });
                }
            });
        if let Some((id, s)) = react
            && self.packet(Packet::Reaction(id, s.clone()))
            && let Some(line) = self.call.lines.iter_mut().find(|l| l.id == id)
        {
            line.reaction = s;
            self.remember();
        }
        if let Some(c) = file_cmd {
            self.file_command(c)
        }
        ui.horizontal(|ui| {
            let r = ui.add_sized(
                [ui.available_width() - 63., 37.],
                TextEdit::singleline(&mut self.call.draft)
                    .hint_text("Message…")
                    .char_limit(4000),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.button("Send").clicked() || enter {
                self.send_message();
                r.request_focus();
            }
        });
    }
}
