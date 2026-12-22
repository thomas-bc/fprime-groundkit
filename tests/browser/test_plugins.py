"""A GDS built with a plugin whose tab fails and one that adds a widget type (`browser-gds`), against Ref."""
import json

import pytest
from playwright.sync_api import expect

from conftest import with_ref
from pages import ELEMENTS, NO_OP, TABS, show


@pytest.fixture(scope="module")
def gds(browser_gds_bin, ref_bin, dictionary, module_out):
    with with_ref(browser_gds_bin, ref_bin, dictionary, module_out) as gds:
        yield gds


def test_a_tab_that_fails_shows_an_error_panel_and_the_other_tabs_stay_live(page, gds, problems):
    show(page, "broken")
    panel = page.locator(".error-panel:visible")
    expect(panel).to_contain_text("Broken")
    expect(panel.locator(".plugin")).to_have_text("broken")
    expect(panel).to_contain_text("fails on purpose")
    page.screenshot(path=f"{gds.out}/broken.png")
    for tab in TABS:
        show(page, tab)
        expect(page.locator(ELEMENTS[tab])).to_be_visible()
    show(page, "events")
    count = page.locator("#events-table tbody tr").count()
    gds.send(NO_OP)
    page.wait_for_function(f"() => document.querySelectorAll('#events-table tbody tr').length >= {count + 2}")
    # The one error of the page is the one of that tab, named.
    assert problems and all("tab broken" in problem for problem in problems), problems
    problems.clear()


def test_a_widget_type_of_a_project_plugin_is_shown_with_the_options_of_the_definition(page):
    # A widget type of a project plugin: the dashboard shows it with the options of the definition.
    show(page, "dashboard")
    page.locator("#dashboard-file").set_input_files({"name": "project.json", "mimeType": "application/json", "buffer": json.dumps(
        {"widgets": [{"type": "link-state", "label": "Radio"}]}).encode()})
    expect(page.locator("gds-widget-link-state")).to_have_text("Radio: connected")
    assert page.locator(".widget-problem").count() == 0
