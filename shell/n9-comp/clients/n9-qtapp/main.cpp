// Реальное Qt6 Widgets-приложение для стенда совместимости n9-comp.
//   n9-qtapp <лог> <режим> [мс]
// режимы: text (редактор), menu (QMenu-попап), combo (выпадающий список), dialog (модальный QDialog),
//         fullscreen (showFullScreen), activation (второе окно по xdg-activation через QWindow::requestActivate)
// В лог пишутся события, по которым стенд проверяет композитор: клавиши, фокус, размер окна, появление попапов.
#include <QApplication>
#include <QComboBox>
#include <QDialog>
#include <QFile>
#include <QInputMethod>
#include <QKeyEvent>
#include <QLabel>
#include <QMainWindow>
#include <QMenu>
#include <QPlainTextEdit>
#include <QPushButton>
#include <QScreen>
#include <QTextStream>
#include <QTimer>
#include <QVBoxLayout>
#include <QWindow>

static QFile g_log;
static void logline(const QString &s) {
    QTextStream t(&g_log);
    t << s << "\n";
    t.flush();
}

class Spy : public QObject {
public:
    bool eventFilter(QObject *o, QEvent *e) override {
        switch (e->type()) {
        case QEvent::KeyPress:
            logline(QString("key %1 on %2").arg(QKeySequence(static_cast<QKeyEvent *>(e)->key()).toString(), o->metaObject()->className()));
            break;
        case QEvent::FocusIn:
            logline(QString("focus-in %1").arg(o->metaObject()->className()));
            break;
        case QEvent::FocusOut:
            logline(QString("focus-out %1").arg(o->metaObject()->className()));
            break;
        case QEvent::Resize:
            if (o->isWidgetType() && static_cast<QWidget *>(o)->isWindow())
                logline(QString("resize %1 %2x%3").arg(o->metaObject()->className()).arg(static_cast<QWidget *>(o)->width()).arg(static_cast<QWidget *>(o)->height()));
            break;
        case QEvent::TouchBegin:
            logline(QString("touch-begin on %1").arg(o->metaObject()->className()));
            break;
        case QEvent::Show:
            if (o->isWidgetType() && static_cast<QWidget *>(o)->isWindow())
                logline(QString("show %1").arg(o->metaObject()->className()));
            break;
        case QEvent::Hide:
            if (o->isWidgetType() && static_cast<QWidget *>(o)->isWindow())
                logline(QString("hide %1").arg(o->metaObject()->className()));
            break;
        default:
            break;
        }
        return false;
    }
};

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    g_log.setFileName(argv[1]);
    g_log.open(QIODevice::WriteOnly | QIODevice::Append);
    QString mode = argv[2];
    int after = argc > 3 ? QString(argv[3]).toInt() : 800;

    QApplication app(argc, argv);
    app.setApplicationName("n9-qtapp");
    app.setDesktopFileName("n9-qtapp");
    Spy spy;
    app.installEventFilter(&spy);
    QObject::connect(QGuiApplication::inputMethod(), &QInputMethod::visibleChanged,
                     [] { logline(QString("im-visible %1").arg(QGuiApplication::inputMethod()->isVisible())); });

    QMainWindow win;
    auto *central = new QWidget;
    auto *lay = new QVBoxLayout(central);
    auto *edit = new QPlainTextEdit;
    edit->setPlaceholderText("n9-qtapp");
    auto *btn = new QPushButton("menu");
    auto *combo = new QComboBox;
    combo->addItems({"один", "два", "три"});
    lay->addWidget(edit, 1);
    lay->addWidget(combo);
    lay->addWidget(btn);
    win.setCentralWidget(central);
    win.setWindowTitle("N9QtApp");
    win.showMaximized();
    edit->setFocus();

    auto *menu = new QMenu(&win);
    menu->addAction("Копировать");
    menu->addAction("Вставить");
    QObject::connect(menu, &QMenu::aboutToShow, [] { logline("popup-shown menu"); });
    QObject::connect(menu, &QMenu::aboutToHide, [] { logline("popup-hidden menu"); });

    QTimer::singleShot(after, [&] {
        logline(QString("ready screen=%1x%2 dpr=%3").arg(win.screen()->size().width()).arg(win.screen()->size().height()).arg(win.devicePixelRatio()));
        logline(QString("window %1x%2 full=%3 max=%4").arg(win.width()).arg(win.height()).arg(win.isFullScreen()).arg(win.isMaximized()));
        if (mode == "menu") menu->popup(btn->mapToGlobal(QPoint(0, -60)));
        else if (mode == "combo") combo->showPopup();
        else if (mode == "dialog") {
            auto *d = new QDialog(&win);
            d->setWindowTitle("Диалог");
            auto *l = new QVBoxLayout(d);
            l->addWidget(new QLabel("Диалог Qt"));
            d->setModal(true);
            d->show();
            QTimer::singleShot(300, [d] { logline(QString("dialog %1x%2").arg(d->width()).arg(d->height())); });
        } else if (mode == "fullscreen") {
            win.showFullScreen();
            QTimer::singleShot(300, [&] { logline(QString("window %1x%2 full=%3").arg(win.width()).arg(win.height()).arg(win.isFullScreen())); });
        }
    });
    return app.exec();
}
