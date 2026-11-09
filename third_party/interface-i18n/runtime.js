import {FluentBundle, FluentResource} from '@fluent/bundle';
// The server appends the selected catalog to this script, then calls this factory.
window.installPlamenuMessages = (lang, source) => {
  const bundle = new FluentBundle(lang);
  bundle.addResource(new FluentResource(source));
  window.plamenuText = (id, args) => {
    const message = bundle.getMessage(id);
    return message?.value == null ? id : bundle.formatPattern(message.value, args);
  };
};
